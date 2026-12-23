#![allow(clippy::unwrap_used)]

mod common;

use std::{path::Path, time::Duration};

use axum::{
    body::Body,
    http::{Method, Request, StatusCode, header},
};
use chapiton::{
    accounts,
    app::now_ms,
    http,
    listen::{bookmarks, history, lists},
};
use common::{ADMIN, LISTENER, Server};
use futures_util::{StreamExt, future::join_all, stream};
use http_body_util::BodyExt;
use rusqlite::{ToSql, params};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::sync::Notify;
use tower::ServiceExt;

const SECOND: i64 = 1000;
const MINUTE: i64 = 60 * SECOND;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;

/// With books 1 to `books`, of ten hours each.
async fn start(books: i64) -> Server {
    let server = Server::start().await;
    run(&server, "insert into library (id, name, created_at) values (1, 'Livres', 0)", params![])
        .await;
    for id in 1..=books {
        add_book(&server, id, 10 * HOUR).await;
    }
    server
}

async fn add_book(server: &Server, id: i64, duration: i64) {
    let sql = "insert into item (id, library_id, title, sort_title, added_at, duration_ms)
               values (?1, 1, 'Livre ' || ?1, 'livre ' || ?1, 0, ?2)";
    run(server, sql, params![id, duration]).await;
}

async fn add_volume(server: &Server, series: i64, item: i64, number: f64) {
    let sql = "insert into item_series (series_id, number, sort_title, item_id)
               values (?1, ?2, 'livre ' || ?3, ?3)";
    run(server, sql, params![series, number, item]).await;
}

/// Changes the database behind the back of the server.
async fn run(server: &Server, sql: &str, values: &[&dyn ToSql]) {
    let connection = rusqlite::Connection::open(server.dir.path().join("test.db")).unwrap();
    connection.busy_timeout(Duration::from_secs(5)).unwrap();
    connection.execute(sql, values).unwrap();
}

fn count(server: &Server, sql: &str) -> i64 {
    let connection = rusqlite::Connection::open(server.dir.path().join("test.db")).unwrap();
    connection.query_row(sql, [], |row| row.get(0)).unwrap()
}

async fn put(server: &Server, item: i64, body: Value) -> Value {
    let uri = format!("/api/v1/me/progress/{item}");
    let (status, answer) = server.call(&server.listener, Method::PUT, &uri, Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    answer
}

/// Ten seconds were heard until this position.
async fn hear(server: &Server, item: i64, position: i64, at: i64) -> Value {
    put(server, item, heard(position, at)).await
}

fn heard(position: i64, at: i64) -> Value {
    json!({ "position_ms": position, "listened_at": at, "listened_ms": 10 * SECOND })
}

fn queued(item: i64, position: i64, at: i64) -> Value {
    let mut report = heard(position, at);
    report["item_id"] = item.into();
    report
}

async fn put_queue(server: &Server, reports: &[Value]) -> Value {
    let body = Some(json!({ "sent_at": now_ms(), "reports": reports }));
    let uri = "/api/v1/me/progress";
    let (status, answer) = server.call(&server.listener, Method::PUT, uri, body).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    answer
}

async fn get(server: &Server, uri: &str) -> Value {
    let (status, answer) = server.get(&format!("/api/v1{uri}")).await;
    assert_eq!(status, StatusCode::OK, "{uri}: {answer}");
    answer
}

async fn position(server: &Server, item: i64) -> Value {
    get(server, &format!("/items/{item}/play")).await["progress"]["position_ms"].clone()
}

/// The places of the sittings, the last one first.
async fn sittings(server: &Server, item: i64) -> Vec<(i64, i64, i64)> {
    let page = get(server, &format!("/me/history?item={item}")).await;
    let number = |row: &Value, name: &str| row[name].as_i64().unwrap();
    let rows = page["items"].as_array().unwrap().iter();
    rows.map(|r| (number(r, "from_ms"), number(r, "to_ms"), number(r, "listened_ms"))).collect()
}

fn ids(page: &Value) -> Vec<i64> {
    page["items"].as_array().unwrap().iter().map(|item| item["id"].as_i64().unwrap()).collect()
}

/// Reads a list to its end, two rows at a time.
async fn all_ids(server: &Server, uri: &str) -> Vec<i64> {
    let (mut all, mut after) = (Vec::new(), String::new());
    loop {
        let sign = if uri.contains('?') { '&' } else { '?' };
        let page = get(server, &format!("{uri}{sign}limit=2{after}")).await;
        all.extend(ids(&page));
        let Some(next) = page["next"].as_str() else { return all };
        after = format!("&after={next}");
    }
}

/// Another device of the listener.
async fn sign_in(server: &Server, device: &'static str) -> String {
    server.app.db.write(move |t| accounts::create_session(t, LISTENER, device)).await.unwrap()
}

// Files

/// A folder with one book, and a file beside it that is not part of the library.
/// Neither is in the folder of the server.
async fn start_with_files() -> (Server, TempDir) {
    let server = start(1).await;
    let disk = TempDir::new().unwrap();
    let folder = disk.path().join("books");
    std::fs::create_dir_all(folder.join("Un livre")).unwrap();
    let bytes: Vec<u8> = (0..100_000_u32).map(|n| (n % 251) as u8).collect();
    std::fs::write(folder.join("Un livre/01 100%.mp3"), &bytes).unwrap();
    std::fs::write(disk.path().join("secret.mp3"), "secret").unwrap();
    let sql = "insert into library_folder (id, library_id, path) values (1, 1, ?1)";
    run(&server, sql, params![folder.to_str().unwrap()]).await;
    run(&server, "update item set folder_id = 1, path = 'Un livre'", params![]).await;
    add_file(&server, 1, "Un livre/01 100%.mp3").await;
    (server, disk)
}

async fn add_file(server: &Server, id: i64, path: &str) {
    let sql = "insert into file (id, item_id, position, path, size, modified_at, start_ms,
                   duration_ms, mime)
               values (?1, 1, ?1, ?2, 100000, 0, (?1 - 1) * 1000, 1000, 'audio/x-test')";
    run(server, sql, params![id, path]).await;
}

#[tokio::test]
async fn a_file_plays_from_anywhere() {
    let (server, _disk) = start_with_files().await;
    let send = async |method: Method, headers: &[(&str, &str)]| {
        server.send(method, "/api/v1/files/1", headers, None).await
    };
    let whole = send(Method::GET, &[]).await;
    assert_eq!((whole.status, whole.body.len()), (StatusCode::OK, 100_000));
    assert_eq!(whole.headers[header::CONTENT_TYPE], "audio/x-test");
    assert_eq!(whole.headers[header::ACCEPT_RANGES], "bytes");
    assert_eq!(whole.headers[header::CACHE_CONTROL], "private, no-cache");

    for (range, expected) in [
        ("bytes=70000-", 70_000..100_000),
        ("bytes=5-9", 5..10),
        ("bytes=-3", 99_997..100_000),
        ("bytes=0-0", 0..1),
        ("bytes=99999-", 99_999..100_000),
        ("bytes=99998-200000", 99_998..100_000),
    ] {
        let part = send(Method::GET, &[("range", range)]).await;
        assert_eq!(part.status, StatusCode::PARTIAL_CONTENT, "{range}");
        assert_eq!(part.body, whole.body[expected.clone()], "{range}");
        let place = format!("bytes {}-{}/100000", expected.start, expected.end - 1);
        assert_eq!(part.headers[header::CONTENT_RANGE], place, "{range}");
    }
    for range in ["bytes=100000-", "bytes=-0", "bytes=5-2", "bytes=99999999999999999999-"] {
        let beyond = send(Method::GET, &[("range", range)]).await;
        assert_eq!(beyond.status, StatusCode::RANGE_NOT_SATISFIABLE, "{range}");
        assert_eq!(beyond.headers[header::CONTENT_RANGE], "bytes */100000", "{range}");
    }

    let head = send(Method::HEAD, &[]).await;
    assert_eq!((head.status, head.body.len()), (StatusCode::OK, 0));
    assert_eq!(head.headers[header::CONTENT_LENGTH], "100000");
}

/// The end of a new file after the start of the old one would be noise.
#[tokio::test]
async fn a_download_does_not_go_on_with_another_file() {
    let (server, _disk) = start_with_files().await;
    let resume = async |known: &str| {
        let headers = [("range", "bytes=99990-"), ("if-range", known)];
        server.send(Method::GET, "/api/v1/files/1", &headers, None).await
    };
    let old = resume("\"unknown\"").await;
    assert_eq!((old.status, old.body.len()), (StatusCode::OK, 100_000));
    for name in [header::ETAG, header::LAST_MODIFIED] {
        let same = resume(old.headers[&name].to_str().unwrap()).await;
        assert_eq!((same.status, same.body.len()), (StatusCode::PARTIAL_CONTENT, 10), "{name}");
    }
}

#[tokio::test]
async fn a_file_outside_of_the_library_does_not_exist() {
    let (server, disk) = start_with_files().await;
    let folder = disk.path().join("books");
    std::os::unix::fs::symlink(disk.path().join("secret.mp3"), folder.join("out.mp3")).unwrap();
    std::os::unix::fs::symlink("Un livre/01 100%.mp3", folder.join("in.mp3")).unwrap();
    // A folder whose name starts like the one of the library.
    std::fs::create_dir(disk.path().join("books2")).unwrap();
    std::fs::write(disk.path().join("books2/a.mp3"), "secret").unwrap();
    let secret = disk.path().join("secret.mp3");
    let paths = [
        ("in.mp3", StatusCode::OK),
        ("out.mp3", StatusCode::NOT_FOUND),
        ("../secret.mp3", StatusCode::NOT_FOUND),
        ("../books2/a.mp3", StatusCode::NOT_FOUND),
        (secret.to_str().unwrap(), StatusCode::NOT_FOUND),
        ("gone.mp3", StatusCode::NOT_FOUND),
        ("Un livre", StatusCode::NOT_FOUND),
        ("in.mp3/a", StatusCode::NOT_FOUND),
        ("", StatusCode::NOT_FOUND),
    ];
    for (id, (path, expected)) in (2..).zip(paths) {
        add_file(&server, id, path).await;
        let (status, answer) = server.get(&format!("/api/v1/files/{id}")).await;
        assert_eq!(status, expected, "{path}");
        assert!(status.is_success() || answer == json!({ "error": "not found" }), "{path}");
    }
    assert_eq!(server.get("/api/v1/files/99").await.0, StatusCode::NOT_FOUND);

    run(&server, "update item set folder_id = null", params![]).await;
    assert_eq!(server.get("/api/v1/files/1").await.0, StatusCode::NOT_FOUND);
}

/// The database may come from another machine: what it says of the folders and
/// of the files is not trusted.
#[tokio::test]
async fn only_sound_is_sent() {
    let (server, disk) = start_with_files().await;
    let folder = disk.path().join("books");
    for name in ["LOUD.MP3", "passwd", "notes.txt", ".mp3"] {
        std::fs::write(folder.join(name), "content").unwrap();
    }
    std::os::unix::fs::symlink("notes.txt", folder.join("link.mp3")).unwrap();
    let everything = "update library_folder set path = '/'";
    run(&server, everything, params![]).await;
    let real = folder.canonicalize().unwrap();
    for (id, (name, expected)) in (2..).zip([
        ("LOUD.MP3", StatusCode::OK),
        ("passwd", StatusCode::NOT_FOUND),
        ("notes.txt", StatusCode::NOT_FOUND),
        ("link.mp3", StatusCode::NOT_FOUND),
        (".mp3", StatusCode::NOT_FOUND),
    ]) {
        add_file(&server, id, &real.join(name).to_string_lossy()[1..]).await;
        assert_eq!(server.get(&format!("/api/v1/files/{id}")).await.0, expected, "{name}");
    }
    // A page that a browser would run, with the rights of the person.
    run(&server, "update file set mime = 'text/html'", params![]).await;
    let answer = server.send(Method::GET, "/api/v1/files/2", &[], None).await;
    assert_eq!(answer.status, StatusCode::OK);
    assert_eq!(answer.headers[header::CONTENT_TYPE], "audio/mpeg");
}

/// Not even when the folder of a library holds it.
#[tokio::test]
async fn nothing_in_the_folder_of_the_server_is_sent() {
    let (server, disk) = start_with_files().await;
    let own = server.dir.path().canonicalize().unwrap();
    let folder = disk.path().join("books");
    let file = own.join("a.mp3");
    std::fs::write(&file, "secret").unwrap();
    std::os::unix::fs::symlink(&own, folder.join("link")).unwrap();
    for (folder, path) in [
        (folder.as_path(), "link/a.mp3"),
        (Path::new("/"), &file.to_str().unwrap()[1..]),
        (own.as_path(), "a.mp3"),
    ] {
        run(&server, "update library_folder set path = ?1", params![folder.to_str()]).await;
        run(&server, "update file set path = ?1", params![path]).await;
        let (status, _) = server.get("/api/v1/files/1").await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path} in {folder:?}");
    }
}

/// As a player that takes it piece after piece.
async fn play(server: &Server) -> Body {
    let request = Request::get("/api/v1/files/1")
        .header("host", "localhost")
        .header("authorization", format!("Bearer {}", server.listener))
        .body(Body::empty());
    let router = http::router(server.app.clone(), Vec::new());
    let answer = router.oneshot(request.unwrap()).await.unwrap();
    assert_eq!(answer.headers()[header::CONTENT_LENGTH], "100000");
    answer.into_body()
}

/// It may last for hours, and the player may have the start only.
#[tokio::test]
async fn a_file_stops_for_whoever_is_signed_out() {
    let (mut server, _disk) = start_with_files().await;
    server.app.patience.look = Duration::ZERO;
    for (change, stops) in [
        ("update user set role = 'admin' where id = 2", false),
        ("update user set disabled = 1 where id = 2", true),
        ("delete from session where user_id = 2", true),
    ] {
        let mut body = play(&server).await;
        let first = body.frame().await.unwrap().unwrap().into_data().unwrap();
        run(&server, change, params![]).await;
        let rest = body.collect().await;
        assert_eq!(rest.is_err(), stops, "{change}");
        assert!(stops || first.len() + rest.unwrap().to_bytes().len() == 100_000, "{change}");
        run(&server, "update user set disabled = 0", params![]).await;
    }
}

/// A cut is worse than a look that comes late.
#[tokio::test]
async fn a_file_is_not_cut_for_another_reason() {
    let (mut server, _disk) = start_with_files().await;
    for (look, change) in [
        // Nobody looks before it is time.
        (Duration::from_secs(60), "update user set disabled = 1 where id = 2"),
        // The database is in trouble.
        (Duration::ZERO, "alter table session rename to elsewhere"),
    ] {
        server.app.patience.look = look;
        let mut body = play(&server).await;
        let first = body.frame().await.unwrap().unwrap().into_data().unwrap();
        run(&server, change, params![]).await;
        let rest = body.collect().await.expect(change).to_bytes();
        assert_eq!(first.len() + rest.len(), 100_000, "{change}");
        run(&server, "update user set disabled = 0", params![]).await;
    }
}

/// Up to 16 pieces wait in memory for a client that reads slowly.
#[tokio::test]
async fn a_file_is_sent_in_small_pieces() {
    let (server, _disk) = start_with_files().await;
    let mut body = play(&server).await;
    let mut pieces = 0;
    while let Some(piece) = body.frame().await {
        assert!(piece.unwrap().into_data().unwrap().len() <= 8 * 1024);
        pieces += 1;
    }
    assert!(pieces > 1);
}

#[tokio::test]
async fn a_player_gets_everything_at_once() {
    let (server, _disk) = start_with_files().await;
    add_file(&server, 2, "gone.mp3").await;
    for start in [2000, 0, 500] {
        let sql = "insert into chapter (item_id, start_ms, title) values (1, ?1, 'c' || ?1)";
        run(&server, sql, params![start]).await;
    }
    let file = |id: i64| {
        let start = (id - 1) * 1000;
        json!({ "id": id, "start_ms": start, "duration_ms": 1000, "mime": "audio/x-test",
                "size": 100_000 })
    };
    let mut expected = json!({
        "duration_ms": 10 * HOUR,
        "files": [file(1), file(2)],
        "chapters": [{ "start_ms": 0, "title": "c0" }, { "start_ms": 500, "title": "c500" },
                     { "start_ms": 2000, "title": "c2000" }],
        "progress": null,
    });
    assert_eq!(get(&server, "/items/1/play").await, expected);

    let at = now_ms();
    expected["progress"] = hear(&server, 1, HOUR, at).await;
    assert_eq!(
        expected["progress"],
        json!({ "item_id": 1, "position_ms": HOUR, "listened_at": at,
                "started_at": at - 10 * SECOND, "finished_at": null })
    );
    assert_eq!(get(&server, "/items/1/play").await, expected);
    assert_eq!(server.get("/api/v1/items/9/play").await.0, StatusCode::NOT_FOUND);
}

// What can make a person lose their position

#[tokio::test]
async fn an_older_position_never_replaces_a_newer_one() {
    let server = start(1).await;
    let tablet = sign_in(&server, "tablet").await;
    let now = now_ms();
    hear(&server, 1, 5 * HOUR, now).await;
    // The tablet was offline, and now sends where the person was before.
    let late = Some(heard(2 * HOUR, now - HOUR));
    let uri = "/api/v1/me/progress/1";
    let (_, answer) = server.call(&tablet, Method::PUT, uri, late).await;
    assert_eq!((&answer["position_ms"], &answer["listened_at"]), (&json!(5 * HOUR), &json!(now)));
    // What was heard on it still counts.
    let all = [(5 * HOUR - 10_000, 5 * HOUR, 10_000), (2 * HOUR - 10_000, 2 * HOUR, 10_000)];
    assert_eq!(sittings(&server, 1).await, all);
}

#[tokio::test]
async fn a_player_that_has_just_loaded_moves_nothing() {
    let server = start(2).await;
    let now = now_ms();
    hear(&server, 1, 5 * HOUR, now - HOUR).await;
    for loaded in [
        json!({ "position_ms": 0, "listened_at": now, "listened_ms": 0 }),
        json!({ "position_ms": 3 * HOUR, "listened_at": now }),
        // What JavaScript makes of a position that is not a number yet.
        json!({ "position_ms": null, "listened_at": now, "listened_ms": null }),
        json!({ "position_ms": null, "listened_at": now, "listened_ms": 5000 }),
        json!({ "position_ms": 0, "listened_at": now, "listened_ms": -5000 }),
        // What remains of a player that is closed.
        json!({ "position_ms": 0, "listened_at": now, "listened_ms": 5000 }),
    ] {
        let answer = put(&server, 1, loaded.clone()).await;
        assert_eq!(answer["position_ms"], 5 * HOUR, "{loaded}");
        assert_eq!(answer["listened_at"], now - HOUR, "{loaded}");
        // Opening a book is not listening to it.
        assert_eq!(put(&server, 2, loaded).await, Value::Null);
    }
    assert_eq!(sittings(&server, 1).await.len(), 1);
    assert_eq!(sittings(&server, 2).await.len(), 0);
    assert_eq!(ids(&get(&server, "/me/listening").await), [1]);
}

#[tokio::test]
async fn a_report_sent_twice_counts_once() {
    let server = start(2).await;
    let start = now_ms() - HOUR;
    let reports: Vec<_> =
        (1..=200).map(|n| queued(1 + n / 101, n * 10_000, start + n * 10_000)).collect();
    // In any order.
    let mut shuffled = reports.clone();
    shuffled.reverse();
    shuffled.swap(3, 150);
    let first = put_queue(&server, &shuffled).await;
    assert_eq!(first[0]["position_ms"], 1_000_000);
    assert_eq!(first[1]["position_ms"], 2_000_000);
    let all = (sittings(&server, 1).await, sittings(&server, 2).await);
    assert_eq!(all, (vec![(0, 1_000_000, 1_000_000)], vec![(1_000_000, 2_000_000, 1_000_000)]));

    // The answer got lost: the phone sends everything again, or a part of it.
    assert_eq!(put_queue(&server, &reports).await, first);
    hear(&server, 1, 500_000, start + 500_000).await;
    hear(&server, 2, 2_000_000, start + 2_000_000).await;
    assert_eq!((sittings(&server, 1).await, sittings(&server, 2).await), all);
    assert_eq!(get(&server, "/me/progress?items=1,2").await, first);
}

/// The last report of a phone, sent again, does not undo what came after it.
#[tokio::test]
async fn a_repeated_report_does_not_bring_a_book_back() {
    let server = start(1).await;
    let now = now_ms();
    hear(&server, 1, HOUR, now).await;
    let uri = "/api/v1/me/progress/1";
    let hide = || server.call(&server.listener, Method::DELETE, uri, None);
    assert_eq!(hide().await.0, StatusCode::NO_CONTENT);
    assert_eq!(hear(&server, 1, HOUR, now).await["position_ms"], HOUR);
    assert_eq!(ids(&get(&server, "/me/listening").await), [0_i64; 0]);
    // Listening again does.
    hear(&server, 1, HOUR + 5000, now + 5000).await;
    assert_eq!(ids(&get(&server, "/me/listening").await), [1]);
}

#[tokio::test]
async fn two_devices_at_once_make_one_position_and_the_newest_wins() {
    let server = start(1).await;
    let mut devices = Vec::new();
    for name in ["phone", "tablet", "car", "computer"] {
        devices.push(sign_in(&server, name).await);
    }
    let start = now_ms() - HOUR;
    let reports = (1..=40).rev().map(|n| {
        let body = Some(heard(n * MINUTE, start + n * MINUTE));
        let device = &devices[n as usize % 4];
        server.call(device, Method::PUT, "/api/v1/me/progress/1", body)
    });
    for ((status, answer), n) in join_all(reports).await.iter().zip((1..=40).rev()) {
        assert_eq!(*status, StatusCode::OK);
        assert!(answer["position_ms"].as_i64().unwrap() >= n * MINUTE, "{answer}");
    }
    assert_eq!(get(&server, "/me/progress?items=1").await.as_array().unwrap().len(), 1);
    let first = server.app.db.read(|c| {
        Ok(c.query_row("select count(*), min(position_ms) from progress", [], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
        })?)
    });
    assert_eq!(first.await.unwrap(), (1, 40 * MINUTE));
}

#[tokio::test]
async fn a_wrong_clock_does_not_lose_the_position() {
    let server = start(1).await;
    let (tablet, car) = (sign_in(&server, "tablet").await, sign_in(&server, "car").await);
    // Two hours ahead, and the app does not say what time it thinks it is.
    let before = now_ms();
    let answer = hear(&server, 1, HOUR, before + 2 * HOUR).await;
    let at = answer["listened_at"].as_i64().unwrap();
    assert!((before - MINUTE..=now_ms()).contains(&at), "brought back to now");
    // The device with the right time goes on.
    let uri = "/api/v1/me/progress/1";
    let right = Some(heard(2 * HOUR, now_ms()));
    let (_, answer) = server.call(&tablet, Method::PUT, uri, right).await;
    assert_eq!(answer["position_ms"], 2 * HOUR);

    // Three hours behind: its reports look older than the last one.
    let clock = now_ms() - 3 * HOUR;
    let mut late = heard(3 * HOUR, clock);
    for sent_at in [clock, clock + 2000] {
        late["sent_at"] = sent_at.into();
        let (_, answer) = server.call(&car, Method::PUT, uri, Some(late.clone())).await;
        assert_eq!(answer["position_ms"], 3 * HOUR);
    }
    let counted: Vec<_> = sittings(&server, 1).await.iter().map(|sitting| sitting.2).collect();
    assert_eq!(counted, [10_000; 3], "sent again, and counted once");
}

/// Two hours ahead, and three hours without a network: only the last reports
/// are in the future, but all of them have a wrong date.
#[tokio::test]
async fn a_queue_from_the_future_stays_in_order() {
    let server = start(1).await;
    let start = now_ms() - HOUR;
    let reports: Vec<_> =
        (1..=18).map(|n| queued(1, n * 10_000, start + n * 10 * MINUTE)).collect();
    let body = Some(json!({ "reports": reports }));
    for _ in 0..2 {
        let uri = "/api/v1/me/progress";
        let (_, answer) = server.call(&server.listener, Method::PUT, uri, body.clone()).await;
        assert_eq!(answer[0]["position_ms"], 180_000);
        assert_eq!(sittings(&server, 1).await, [(0, 180_000, 180_000)]);
    }
}

/// The clock of the phone was wrong for a while, and is right again.
#[tokio::test]
async fn a_few_wrong_dates_do_not_spoil_a_queue() {
    let server = start(2).await;
    let now = now_ms();
    let wrong = now + 1000 * DAY;
    let reports = [
        queued(1, 2 * HOUR, now - DAY),
        queued(2, HOUR, wrong),
        queued(2, HOUR + 10_000, wrong + 10_000),
    ];
    let answer = put_queue(&server, &reports).await;
    assert_eq!(answer[0]["listened_at"], now - DAY);
    assert_eq!(answer[1]["position_ms"], HOUR + 10_000);
    let history = get(&server, "/me/history?item=2").await;
    assert_eq!(ids(&history).len(), 1);
    assert!(history["items"][0]["ended_at"].as_i64().unwrap() <= now_ms() + MINUTE);
}

/// A small computer without a battery may start in the wrong year.
#[tokio::test]
async fn a_date_from_a_wrong_server_clock_does_not_block_a_book() {
    let server = start(1).await;
    hear(&server, 1, HOUR, now_ms() - HOUR).await;
    let sql = "update progress set listened_at = listened_at + ?1, finished_at = listened_at + ?1";
    run(&server, sql, params![1000 * DAY]).await;
    let answer = hear(&server, 1, 2 * HOUR, now_ms()).await;
    assert_eq!((&answer["position_ms"], &answer["finished_at"]), (&json!(2 * HOUR), &Value::Null));
}

#[tokio::test]
async fn a_new_duration_does_not_move_anyone() {
    let server = start(1).await;
    let now = now_ms();
    hear(&server, 1, 5 * HOUR, now - 50 * SECOND).await;
    // One file is missing for a day. The phone still has the whole book.
    let set = "update item set duration_ms = ?1";
    run(&server, set, params![2 * HOUR]).await;
    assert_eq!(position(&server, 1).await, 2 * HOUR);
    let answer = hear(&server, 1, 5 * HOUR + 10_000, now - 40 * SECOND).await;
    assert_eq!((&answer["position_ms"], &answer["finished_at"]), (&json!(2 * HOUR), &Value::Null));
    assert_eq!(ids(&get(&server, "/me/listening").await), [1]);
    // Not even read.
    run(&server, set, params![0]).await;
    let answer = hear(&server, 1, 5 * HOUR + 20_000, now - 30 * SECOND).await;
    assert_eq!(answer["position_ms"], 5 * HOUR + 20_000);
    assert_eq!(answer["finished_at"], Value::Null);
    run(&server, set, params![10 * HOUR]).await;
    assert_eq!(position(&server, 1).await, 5 * HOUR + 20_000);

    add_book(&server, 2, 0).await;
    assert_eq!(hear(&server, 2, 10_000, now).await["finished_at"], Value::Null);
}

/// A player that starts at 0 and only then goes to the right place, or a tap
/// that is corrected at once.
#[tokio::test]
async fn a_moment_at_the_wrong_place_moves_nothing() {
    let server = start(3).await;
    let start = now_ms() - HOUR;
    let moment = |position: i64, at: i64, listened: i64| json!({ "position_ms": position, "listened_at": at, "listened_ms": listened });
    hear(&server, 1, 5 * HOUR, start).await;
    put(&server, 2, json!({ "listened_at": start, "finished": true })).await;
    for (place, at) in [(250, MINUTE), (9 * HOUR, 2 * MINUTE), (HOUR, 3 * MINUTE)] {
        let answer = put(&server, 1, moment(place, start + at, 250)).await;
        assert_eq!(answer["position_ms"], 5 * HOUR, "{place}");
    }
    // A moment at the right place counts.
    let answer = put(&server, 1, moment(5 * HOUR + 250, start + 4 * MINUTE, 250)).await;
    assert_eq!(answer["position_ms"], 5 * HOUR + 250);
    // Whoever stays there has chosen it, also with a player that reports often.
    let mut answer = Value::Null;
    for n in 1..=8 {
        answer =
            put(&server, 1, moment(HOUR + n * 1000, start + 5 * MINUTE + n * 1000, 1000)).await;
    }
    assert_eq!(answer["position_ms"], HOUR + 8000);
    // A finished book is not played again because it was opened.
    let answer = put(&server, 2, moment(250, start + MINUTE, 250)).await;
    assert_eq!(answer["finished_at"], start);
    // Nothing to lose in a book that was never heard.
    let answer = put(&server, 3, moment(HOUR, start + MINUTE, 250)).await;
    assert_eq!(answer["position_ms"], HOUR);
}

/// A phone that leaves the house waits for an answer that never comes, and the
/// person goes on with something else.
#[tokio::test]
async fn a_slow_network_is_not_a_wrong_clock() {
    let server = start(1).await;
    let tablet = sign_in(&server, "tablet").await;
    let now = now_ms();
    let uri = "/api/v1/me/progress/1";
    let (_, answer) =
        server.call(&tablet, Method::PUT, uri, Some(heard(2 * HOUR, now - 5000))).await;
    assert_eq!(answer["position_ms"], 2 * HOUR);
    let mut late = heard(HOUR, now - 45_000);
    late["sent_at"] = (now - 45_000).into();
    let answer = put(&server, 1, late.clone()).await;
    assert_eq!(
        (&answer["position_ms"], &answer["listened_at"]),
        (&json!(2 * HOUR), &json!(now - 5000))
    );
    // Sent again, and faster.
    late["sent_at"] = now.into();
    put(&server, 1, late).await;
    assert_eq!(sittings(&server, 1).await.len(), 2);
}

/// The phone was offline while somebody changed its clock, and changed it back.
#[tokio::test]
async fn a_wrong_date_does_not_win_over_what_came_after_it() {
    let server = start(3).await;
    let now = now_ms();
    for (id, wrong) in [(1, now + 3 * DAY), (2, 5 * HOUR)] {
        let reports = [
            queued(id, HOUR, wrong),
            queued(id, HOUR + 10_000, wrong + 10_000),
            queued(id, 5 * HOUR, now - 10 * MINUTE),
        ];
        let answer = put_queue(&server, &reports).await;
        assert_eq!(answer[0]["position_ms"], 5 * HOUR);
        assert_eq!(answer[0]["listened_at"], now - 10 * MINUTE);
        let places: Vec<_> = sittings(&server, id).await.iter().map(|sitting| sitting.1).collect();
        assert_eq!(places, [5 * HOUR, HOUR + 10_000]);
    }
    // An empty battery, a flight, and the date comes back with the network.
    hear(&server, 3, HOUR, now - DAY).await;
    let reports: Vec<_> =
        (1..=20).map(|n| queued(3, HOUR + n * 10_000, 3 * DAY + n * 10_000)).collect();
    let answer = put_queue(&server, &reports).await;
    assert_eq!(answer[0]["position_ms"], HOUR + 200_000);
    assert_eq!(sittings(&server, 3).await[0].2, 200_000);
}

/// Without a battery for its clock, a device is in 1970 each time it starts.
#[tokio::test]
async fn a_clock_that_starts_again_keeps_the_order() {
    let server = start(1).await;
    hear(&server, 1, HOUR, now_ms() - DAY).await;
    let first = (1..=100).map(|n| queued(1, HOUR + n * 10_000, n * 10_000));
    let second = (101..=120).map(|n| queued(1, HOUR + n * 10_000, (n - 100) * 10_000));
    let answer = put_queue(&server, &first.chain(second).collect::<Vec<_>>()).await;
    assert_eq!(answer[0]["position_ms"], HOUR + 1_200_000);
    let heard: Vec<_> = sittings(&server, 1).await.iter().map(|sitting| sitting.2).collect();
    assert_eq!(heard.iter().sum::<i64>(), 1_210_000, "{heard:?}");
}

/// And it still is when it sends what it kept.
#[tokio::test]
async fn a_clock_that_was_never_set_keeps_the_order() {
    let server = start(1).await;
    let reports = [
        queued(1, HOUR, 30 * MINUTE),
        queued(1, HOUR + 10_000, 30 * MINUTE + 10_000),
        // Started again.
        queued(1, 5 * HOUR, 5 * MINUTE),
        queued(1, 5 * HOUR + 10_000, 5 * MINUTE + 10_000),
    ];
    let body = Some(json!({ "sent_at": 60 * MINUTE, "reports": reports }));
    let uri = "/api/v1/me/progress";
    let now = now_ms();
    let (_, answer) = server.call(&server.listener, Method::PUT, uri, body).await;
    assert_eq!(answer[0]["position_ms"], 5 * HOUR + 10_000);
    // The device knows how long ago it was: a newer position elsewhere wins.
    let late = now - answer[0]["listened_at"].as_i64().unwrap();
    assert!((53 * MINUTE..56 * MINUTE).contains(&late), "{late}");
    let places: Vec<_> = sittings(&server, 1).await.iter().map(|s| (s.1, s.2)).collect();
    assert_eq!(places, [(5 * HOUR + 10_000, 20_000), (HOUR + 10_000, 20_000)]);
}

/// In 1970 after a start, then set by hand to a wrong day.
#[tokio::test]
async fn two_kinds_of_wrong_dates_lose_no_book() {
    let server = start(2).await;
    let ahead = now_ms() + 3 * DAY;
    let reports = [
        queued(1, 5 * HOUR, 5 * HOUR),
        queued(1, 5 * HOUR + 10_000, 5 * HOUR + 10_000),
        queued(2, HOUR, ahead),
        queued(2, HOUR + 10_000, ahead + 10_000),
    ];
    let answer = put_queue(&server, &reports).await;
    assert_eq!(answer[0]["position_ms"], 5 * HOUR + 10_000, "{answer}");
    assert_eq!(answer[1]["position_ms"], HOUR + 10_000);
    for id in [1, 2] {
        assert_eq!(sittings(&server, id).await[0].2, 20_000);
    }
}

/// The app does not say what time it thinks it is, but its last report does.
#[tokio::test]
async fn one_wrong_date_does_not_change_the_others() {
    let server = start(1).await;
    let now = now_ms();
    let reports = [
        queued(1, HOUR, now - 3 * HOUR),
        queued(1, HOUR + 10_000, now + 3 * DAY),
        queued(1, 5 * HOUR, now - HOUR),
    ];
    let body = Some(json!({ "reports": reports }));
    let uri = "/api/v1/me/progress";
    let (_, answer) = server.call(&server.listener, Method::PUT, uri, body).await;
    assert_eq!(
        (&answer[0]["position_ms"], &answer[0]["listened_at"]),
        (&json!(5 * HOUR), &json!(now - HOUR))
    );
}

/// Less than a minute is not corrected, and must not hold up the other devices.
#[tokio::test]
async fn a_clock_a_little_ahead_does_not_refuse_the_others() {
    let server = start(1).await;
    let tablet = sign_in(&server, "tablet").await;
    let now = now_ms();
    let mut ahead = heard(HOUR, now + 40_000);
    ahead["sent_at"] = (now + 40_000).into();
    let uri = "/api/v1/me/progress/1";
    server.call(&tablet, Method::PUT, uri, Some(ahead)).await;
    let answer = hear(&server, 1, 5 * HOUR, now_ms()).await;
    assert_eq!(answer["position_ms"], 5 * HOUR);
}

/// Nothing that is tapped by mistake loses a position.
#[tokio::test]
async fn a_book_marked_by_mistake_still_gets_its_position() {
    let server = start(1).await;
    let now = now_ms();
    put(&server, 1, json!({ "listened_at": now - 2000, "finished": true })).await;
    put(&server, 1, json!({ "listened_at": now - 1000, "finished": false })).await;
    // The phone was offline until now.
    let answer = hear(&server, 1, 5 * HOUR, now - HOUR).await;
    assert_eq!(answer["position_ms"], 5 * HOUR);
}

#[tokio::test]
async fn the_place_before_a_wrong_tap_is_kept() {
    let server = start(1).await;
    let start = now_ms() - HOUR;
    for n in 0..6 {
        hear(&server, 1, 5 * HOUR + n * 10_000, start + n * 10_000).await;
    }
    let before = 5 * HOUR + 50_000;
    // A tap on the last chapter, on its last seconds even: not finished.
    let answer = hear(&server, 1, 10 * HOUR - 5000, start + 60_000).await;
    assert_eq!(answer["finished_at"], Value::Null);
    // The player starts at 0 instead of the right place.
    hear(&server, 1, 5000, start + 70_000).await;
    let places: Vec<_> = sittings(&server, 1).await.into_iter().map(|s| (s.0, s.1)).collect();
    let expected = [(0, 5000), (10 * HOUR - 15_000, 10 * HOUR - 5000), (5 * HOUR - 10_000, before)];
    assert_eq!(places, expected);
}

/// Going back many times by a little ends far from where the person was.
#[tokio::test]
async fn going_back_step_by_step_keeps_the_furthest_place() {
    let server = start(1).await;
    let start = now_ms() - HOUR;
    for n in 0..30 {
        hear(&server, 1, 5 * HOUR - n * 30_000, start + n * 10_000).await;
    }
    let furthest = sittings(&server, 1).await.iter().map(|sitting| sitting.1).max();
    assert_eq!(furthest, Some(5 * HOUR));
}

#[tokio::test]
async fn a_phone_that_was_offline_for_a_week_brings_everything() {
    let server = start(3).await;
    let now = now_ms();
    // Its player speaks first, before the reports that it kept.
    hear(&server, 2, 3 * HOUR, now).await;
    let mut kept = Vec::new();
    for day in 2..=6 {
        for n in 0..30 {
            let heard_before = ((6 - day) * 30 + n) * 10_000;
            kept.push(queued(1, HOUR + heard_before, now - day * DAY + n * 10_000));
        }
    }
    kept.push(queued(2, 9 * HOUR, now - 2 * DAY));
    // This book was deleted meanwhile.
    kept.push(queued(99, HOUR, now - 2 * DAY));
    let answer = put_queue(&server, &kept).await;
    assert_eq!(answer.as_array().unwrap().len(), 2);
    assert_eq!(answer[0]["position_ms"], HOUR + 149 * 10_000);
    assert_eq!(answer[1]["position_ms"], 3 * HOUR);
    let days = sittings(&server, 1).await;
    assert_eq!(days.len(), 5);
    assert!(days.iter().all(|sitting| sitting.2 == 300_000), "{days:?}");
    assert_eq!(sittings(&server, 2).await[1].1, 9 * HOUR);

    let too_many = vec![queued(1, 0, now); 201];
    let body = Some(json!({ "reports": too_many }));
    let uri = "/api/v1/me/progress";
    let (status, _) = server.call(&server.listener, Method::PUT, uri, body).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

/// The phone does not know that the book was removed, and another one added.
#[tokio::test]
async fn a_position_for_a_removed_book_never_goes_to_the_next_one() {
    let server = start(2).await;
    let now = now_ms();
    hear(&server, 2, HOUR, now - DAY).await;
    run(&server, "update item set missing_at = 1 where id = 2", params![]).await;
    let uri = "/api/v1/items/2?lose_positions=true";
    let removed = server.call(&server.admin, Method::DELETE, uri, None).await.0;
    assert_eq!(removed, StatusCode::NO_CONTENT);
    let new = "insert into item (library_id, title, sort_title, added_at, duration_ms)
               values (1, 'Nouveau', 'nouveau', 0, 36000000)";
    run(&server, new, params![]).await;

    let mark = json!({ "position_ms": HOUR });
    for (method, uri, body) in [
        (Method::PUT, "/api/v1/me/progress/2", heard(HOUR, now)),
        (Method::POST, "/api/v1/items/2/bookmarks", mark),
    ] {
        let (status, answer) = server.call(&server.listener, method, uri, Some(body)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{uri}: {answer}");
    }
    // The other books of the phone are not held up.
    let queue = [queued(2, HOUR, now - MINUTE), queued(1, MINUTE, now)];
    let saved = put_queue(&server, &queue).await;
    assert_eq!((saved.as_array().unwrap().len(), &saved[0]["item_id"]), (1, &json!(1)));
    assert_eq!(count(&server, "select count(*) from progress where item_id <> 1"), 0);
    assert_eq!(count(&server, "select count(*) from listening where item_id <> 1"), 0);
    assert_eq!(count(&server, "select count(*) from bookmark"), 0);
}

/// Its last report is still on its way when the account is removed, and another
/// one made.
#[tokio::test]
async fn a_position_of_a_removed_account_never_goes_to_the_next_one() {
    static ARRIVED: Notify = Notify::const_new();
    static GO_ON: Notify = Notify::const_new();
    let server = start(1).await;
    let account = |name: &'static str| {
        server.app.db.write(move |t| {
            let id = accounts::create_user(t, name, "", accounts::Role::Listener)?;
            Ok((id, accounts::create_session(t, id, "phone")?))
        })
    };
    let (old, token) = account("old").await.unwrap();
    let report = heard(HOUR, now_ms()).to_string();
    let first = stream::once(async {
        ARRIVED.notify_one();
        Ok::<_, std::convert::Infallible>("{".to_owned())
    });
    let rest = stream::once(async move {
        GO_ON.notified().await;
        Ok(report[1..].to_owned())
    });
    let request = Request::put("/api/v1/me/progress/1")
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "application/json")
        .body(Body::from_stream(first.chain(rest)))
        .unwrap();
    let router = http::router(server.app.clone(), Vec::new());
    let change = async {
        ARRIVED.notified().await;
        let uri = format!("/api/v1/users/{old}");
        let removed = server.call(&server.admin, Method::DELETE, &uri, None).await.0;
        assert_eq!(removed, StatusCode::NO_CONTENT);
        let new = account("new").await.unwrap().0;
        // The page of another administrator still shows the old one.
        let disable = Some(json!({ "disabled": true }));
        let status = server.call(&server.admin, Method::PATCH, &uri, disable).await.0;
        assert_eq!(status, StatusCode::NOT_FOUND);
        GO_ON.notify_one();
        new
    };
    let (answer, new) = tokio::join!(router.oneshot(request), change);
    assert!(!answer.unwrap().status().is_success());
    assert_ne!(new, old);
    for table in ["progress", "listening"] {
        assert_eq!(count(&server, &format!("select count(*) from {table}")), 0, "{table}");
    }
    let body = Some(heard(HOUR, now_ms()));
    let (status, _) = server.call(&token, Method::PUT, "/api/v1/me/progress/1", body).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn strange_numbers_break_nothing() {
    let server = start(1).await;
    let bookmarks = "/api/v1/items/1/bookmarks";
    let numbers = [i64::MIN, -1, 0, 1, i64::MAX];
    for listened_at in numbers {
        for position in numbers {
            for other in numbers {
                let body = json!({ "position_ms": position, "listened_at": listened_at,
                                   "listened_ms": other, "sent_at": position });
                let answer = put(&server, 1, body).await;
                let place = answer["position_ms"].as_i64().unwrap_or(0);
                assert!((0..=10 * HOUR).contains(&place), "{answer}");
            }
        }
    }
    // Nobody hears more than what a day holds.
    for days in ["days=9999999999", "days=-1&offset_minutes=-9223372036854775808", "days=2"] {
        let stats = get(&server, &format!("/me/stats?{days}")).await;
        for day in stats["days"].as_array().unwrap() {
            assert!(day["listened_ms"].as_i64().unwrap() <= DAY, "{day}");
        }
    }
    for position in numbers {
        let body = Some(json!({ "position_ms": position }));
        let (status, answer) = server.call(&server.listener, Method::POST, bookmarks, body).await;
        assert!(status.is_success());
        assert!((0..=10 * HOUR).contains(&answer["position_ms"].as_i64().unwrap()));
    }
    let max = i64::MAX;
    for uri in [
        "/me/listening?after=1",
        "/me/listening?after=1:x",
        "/me/finished?after=1:2:3",
        "/me/next?after=1:2",
        "/me/history?item=1&after=:",
        "/me/progress?items=1,a",
        "/items/1/bookmarks?after=x",
        &format!("/me/listening?after={max}0:1"),
        &format!("/me/progress?items={}", vec!["1"; 201].join(",")),
    ] {
        let (status, _) = server.get(&format!("/api/v1{uri}")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}");
    }
}

// Finished

#[tokio::test]
async fn a_book_is_finished_when_only_the_credits_remain() {
    let server = start(0).await;
    let start = now_ms() - HOUR;
    for (id, duration, story, credits) in [
        // Half an hour: the last 40 seconds are still the story.
        (1, 30 * MINUTE, 40 * SECOND, 30 * SECOND),
        // The last two minutes of 60 hours too.
        (2, 60 * HOUR, 2 * MINUTE, 50 * SECOND),
        // The end of a file is rarely where the tags say.
        (3, 10 * HOUR, 61 * SECOND, -2 * SECOND),
    ] {
        add_book(&server, id, duration).await;
        hear(&server, id, duration - story - 10_000, start).await;
        let answer = hear(&server, id, duration - story, start + 10_000).await;
        assert_eq!(answer["finished_at"], Value::Null, "book {id}");
        let answer = hear(&server, id, duration - credits, start + 20_000).await;
        assert_eq!(answer["finished_at"], start + 20_000, "book {id}");
        // The credits go on: the date stays.
        let answer = hear(&server, id, duration, start + 30_000).await;
        assert_eq!(answer["finished_at"], start + 20_000, "book {id}");
    }
}

#[tokio::test]
async fn a_finished_book_can_be_played_again() {
    let server = start(2).await;
    let start = now_ms() - HOUR;
    let mark = |finished: bool, at: i64| json!({ "listened_at": at, "finished": finished });
    let lists = async || {
        (ids(&get(&server, "/me/listening").await), ids(&get(&server, "/me/finished").await))
    };
    hear(&server, 1, 9 * HOUR, start + MINUTE).await;
    // From the page of the book, which does not know the position.
    let answer = put(&server, 1, mark(true, start + 2 * MINUTE)).await;
    assert_eq!(
        (&answer["position_ms"], &answer["finished_at"]),
        (&json!(9 * HOUR), &json!(start + 2 * MINUTE))
    );
    assert_eq!(lists().await, (vec![], vec![1]));
    // Heard before, on a phone that was offline.
    let answer = hear(&server, 1, 8 * HOUR, start + MINUTE + 30_000).await;
    assert_eq!(answer["finished_at"], start + 2 * MINUTE);

    let answer = put(&server, 1, mark(false, start + 3 * MINUTE)).await;
    assert_eq!((&answer["position_ms"], &answer["finished_at"]), (&json!(8 * HOUR), &Value::Null));
    assert_eq!(lists().await, (vec![1], vec![]));

    put(&server, 1, mark(true, start + 4 * MINUTE)).await;
    hear(&server, 1, MINUTE, start + 5 * MINUTE).await;
    assert_eq!(lists().await, (vec![1], vec![]), "played again");

    // A book listened to elsewhere.
    let answer = put(&server, 2, mark(true, start + 6 * MINUTE)).await;
    assert_eq!(
        (&answer["position_ms"], &answer["finished_at"]),
        (&json!(0), &json!(start + 6 * MINUTE))
    );
    assert_eq!(lists().await, (vec![1], vec![2]));
}

/// The player says what was heard until it closed, a little after the tap.
#[tokio::test]
async fn closing_the_player_does_not_undo_finished() {
    let server = start(1).await;
    let start = now_ms() - HOUR;
    hear(&server, 1, 9 * HOUR, start).await;
    put(&server, 1, json!({ "listened_at": start + 8000, "finished": true })).await;
    let answer = hear(&server, 1, 9 * HOUR + 10_000, start + 10_000).await;
    assert_eq!(answer["finished_at"], start + 8000);
    assert_eq!(answer["position_ms"], 9 * HOUR + 10_000);
    let answer = hear(&server, 1, 9 * HOUR + 20_000, start + 20_000).await;
    assert_eq!(answer["finished_at"], Value::Null, "still listening");
}

#[tokio::test]
async fn a_book_that_was_never_started_is_not_in_progress() {
    let server = start(1).await;
    let body =
        json!({ "position_ms": 0, "listened_at": now_ms(), "listened_ms": 0, "finished": false });
    assert_eq!(put(&server, 1, body).await, Value::Null);
    assert_eq!(ids(&get(&server, "/me/listening").await), [0_i64; 0]);
    // Marked as finished by mistake: "resume" must not play it.
    let now = now_ms();
    put(&server, 1, json!({ "listened_at": now - 2000, "finished": true })).await;
    let answer = put(&server, 1, json!({ "listened_at": now - 1000, "finished": false })).await;
    assert_eq!((&answer["position_ms"], &answer["finished_at"]), (&json!(0), &Value::Null));
    assert_eq!(ids(&get(&server, "/me/listening").await), [0_i64; 0]);
    // Heard at last.
    hear(&server, 1, MINUTE, now).await;
    assert_eq!(ids(&get(&server, "/me/listening").await), [1]);
}

/// A finished book often comes from another server without a position, and with
/// the date when it was started.
#[tokio::test]
async fn undoing_finished_keeps_the_date_when_a_book_was_started() {
    let server = start(1).await;
    let now = now_ms();
    let sql = "insert into progress
                   (user_id, item_id, position_ms, listened_at, started_at, finished_at)
               values (?1, 1, 0, ?2, ?3, ?2)";
    run(&server, sql, params![LISTENER, now - 300 * DAY, now - 330 * DAY]).await;
    put(&server, 1, json!({ "listened_at": now - 1000, "finished": false })).await;
    assert_eq!(ids(&get(&server, "/me/listening").await), [0_i64; 0]);
    let answer = hear(&server, 1, MINUTE, now).await;
    assert_eq!(answer["started_at"], now - 330 * DAY);
}

/// The clock of a computer is often a little late: the tap comes after the last
/// position of the phone, and seems to come before it.
#[tokio::test]
async fn a_tap_on_a_device_a_little_late_is_not_ignored() {
    let server = start(2).await;
    let computer = sign_in(&server, "computer").await;
    let now = now_ms();
    let tap = async |item: i64, finished: bool, at: i64| {
        let mut body = heard(3 * HOUR, at);
        body["finished"] = finished.into();
        let uri = format!("/api/v1/me/progress/{item}");
        server.call(&computer, Method::PUT, &uri, Some(body)).await.1
    };
    hear(&server, 1, 9 * HOUR, now).await;
    // Too old to be a late clock.
    assert_eq!(tap(1, true, now - 70_000).await["finished_at"], Value::Null);
    let answer = tap(1, true, now - 50_000).await;
    assert_eq!(answer["finished_at"], now - 50_000);
    assert_eq!((&answer["position_ms"], &answer["listened_at"]), (&json!(9 * HOUR), &json!(now)));
    // The phone went through the credits, and that finished the book.
    hear(&server, 2, 10 * HOUR - 70_000, now - 10_000).await;
    assert_eq!(hear(&server, 2, 10 * HOUR, now).await["finished_at"], now);
    assert_eq!(tap(2, false, now - 50_000).await["finished_at"], Value::Null);
    // On one device, what the player says when it closes may arrive first.
    let answer = put(&server, 2, json!({ "listened_at": now - 300, "finished": true })).await;
    assert_eq!(answer["finished_at"], now - 300);
}

#[tokio::test]
async fn the_last_tap_wins() {
    let server = start(1).await;
    let computer = sign_in(&server, "computer").await;
    let now = now_ms();
    hear(&server, 1, 9 * HOUR, now - 30_000).await;
    put(&server, 1, json!({ "listened_at": now, "finished": true })).await;
    // Before the other tap, and before or after what was heard last.
    for at in [now - 40_000, now - 20_000] {
        let body = Some(json!({ "listened_at": at, "finished": false }));
        let uri = "/api/v1/me/progress/1";
        let (_, answer) = server.call(&computer, Method::PUT, uri, body).await;
        assert_eq!(answer["finished_at"], now);
    }
}

/// The same device knows the order of what it says.
#[tokio::test]
async fn a_tap_sent_again_does_not_win_over_what_came_after_it() {
    let server = start(1).await;
    let now = now_ms();
    let reports = [
        queued(1, 9 * HOUR, now - 60_000),
        json!({ "item_id": 1, "listened_at": now - 40_000, "finished": true }),
        // Played again.
        queued(1, HOUR, now - 20_000),
        queued(1, HOUR + 10_000, now - 10_000),
    ];
    let first = put_queue(&server, &reports).await;
    assert_eq!(
        (&first[0]["position_ms"], &first[0]["finished_at"]),
        (&json!(HOUR + 10_000), &Value::Null)
    );
    assert_eq!(put_queue(&server, &reports).await, first);
    assert_eq!(put_queue(&server, &reports[1..2]).await, first);
}

// Lists

#[tokio::test]
async fn the_home_page_lists_books_in_the_right_order() {
    let server = start(9).await;
    let now = now_ms();
    for id in 1..=9 {
        hear(&server, id, id * MINUTE, now - (id * 7 % 10) * MINUTE).await;
    }
    for id in [2, 5, 7] {
        put(&server, id, json!({ "listened_at": now - id, "finished": true })).await;
    }
    let uri = "/api/v1/me/progress/4";
    let (status, _) = server.call(&server.listener, Method::DELETE, uri, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(position(&server, 4).await, 4 * MINUTE);

    assert_eq!(all_ids(&server, "/me/listening").await, [3, 6, 9, 8, 1]);
    assert_eq!(all_ids(&server, "/me/finished").await, [2, 5, 7]);
    let first = get(&server, "/me/listening?limit=1").await;
    let first = &first["items"][0];
    assert_eq!((&first["title"], &first["missing"]), (&json!("Livre 3"), &json!(false)));
    assert_eq!(first["progress"], get(&server, "/me/progress?items=8,3").await[1]);
    let last = get(&server, "/me/finished?limit=3").await;
    assert_eq!(last.get("next"), Some(&Value::Null));
}

#[tokio::test]
async fn the_next_volume_of_each_series() {
    let server = start(0).await;
    // Series 1 has 1, 2, 2 again, 2.5, 3 and one without a number. Series 2
    // has 1 and 2. Series 3 holds both. Series 4 is finished.
    let volumes = [
        (1, 1, 1.0),
        (1, 2, 2.0),
        (1, 3, 2.0),
        (1, 4, 2.5),
        (1, 5, 3.0),
        (1, 6, 1e9),
        (2, 7, 1.0),
        (2, 8, 2.0),
        (3, 1, 1.0),
        (3, 2, 2.0),
        (3, 7, 3.0),
        (3, 8, 4.0),
        (4, 9, 1.0),
        (4, 10, 2.0),
    ];
    for id in 1..=10 {
        add_book(&server, id, HOUR).await;
    }
    for id in 1..=4 {
        let sql = "insert into series (id, library_id, name, key, sort_name)
                   values (?1, 1, 's' || ?1, 's' || ?1, 's' || ?1)";
        run(&server, sql, params![id]).await;
    }
    for (series, item, number) in volumes {
        add_volume(&server, series, item, number).await;
    }
    let start = now_ms() - DAY;
    let finish = async |id: i64, minute: i64| {
        let at = start + minute * MINUTE;
        put(&server, id, json!({ "listened_at": at, "finished": true })).await;
    };
    let next = async || all_ids(&server, "/me/next").await;
    assert_eq!(next().await, [0_i64; 0]);
    finish(9, 1).await;
    finish(10, 2).await;
    assert_eq!(next().await, [0_i64; 0], "nothing after the last volume");
    finish(1, 3).await;
    // The same book through series 1 and 3 comes once.
    assert_eq!(ids(&get(&server, "/me/next").await), [2]);
    finish(7, 4).await;
    // Series 3 now goes on after volume 3: the same book as series 2.
    assert_eq!(ids(&get(&server, "/me/next").await), [8, 2]);
    finish(2, 5).await;
    // Not the other edition of volume 2.
    assert_eq!(ids(&get(&server, "/me/next").await), [8, 4]);
    assert_eq!(get(&server, "/me/next").await["items"][0]["progress"], Value::Null);
    // Started: it is in the list of those.
    hear(&server, 4, MINUTE, start + 6 * MINUTE).await;
    assert_eq!(ids(&get(&server, "/me/next").await), [8]);
    finish(4, 7).await;
    assert_eq!(ids(&get(&server, "/me/next").await), [5, 8]);
    finish(5, 8).await;
    assert_eq!(ids(&get(&server, "/me/next").await), [8], "not the book without a number");
    // The first volume again: what comes next has not changed.
    put(&server, 1, json!({ "listened_at": start + 9 * MINUTE, "finished": false })).await;
    finish(1, 10).await;
    assert_eq!(ids(&get(&server, "/me/next").await), [8]);
    // The other edition of volume 2 of series 2 is started.
    add_book(&server, 11, HOUR).await;
    add_volume(&server, 2, 11, 2.0).await;
    add_volume(&server, 3, 11, 4.0).await;
    hear(&server, 11, MINUTE, start + 11 * MINUTE).await;
    assert_eq!(next().await, [0_i64; 0]);
}

/// Marked by mistake, and corrected: it was not started.
#[tokio::test]
async fn a_volume_that_was_only_marked_still_comes_next() {
    let server = start(2).await;
    let sql =
        "insert into series (id, library_id, name, key, sort_name) values (1, 1, 's', 's', 's')";
    run(&server, sql, params![]).await;
    let at = now_ms() - HOUR;
    let mark = async |id: i64, finished: bool, at: i64| {
        put(&server, id, json!({ "listened_at": at, "finished": finished })).await;
        ids(&get(&server, "/me/next").await)
    };
    for id in [1, 2] {
        add_volume(&server, 1, id, id as f64).await;
    }
    assert_eq!(mark(1, true, at).await, [2]);
    assert_eq!(mark(2, true, at + 1000).await, [0_i64; 0]);
    assert_eq!(mark(2, false, at + 2000).await, [2]);
}

#[tokio::test]
async fn every_page_of_the_next_volumes_is_reached() {
    let server = start(0).await;
    let start = now_ms() - DAY;
    let mut expected = Vec::new();
    for series in 1..=7 {
        let sql = "insert into series (id, library_id, name, key, sort_name)
                   values (?1, 1, 's' || ?1, 's' || ?1, 's' || ?1)";
        run(&server, sql, params![series]).await;
        // The first book is in all the series: seven answers for one date.
        for (item, number) in [(1, 1.0), (series + 1, 2.0)] {
            if item != 1 || series == 1 {
                add_book(&server, item, HOUR).await;
            }
            add_volume(&server, series, item, number).await;
        }
        expected.push(series + 1);
    }
    put(&server, 1, json!({ "listened_at": start, "finished": true })).await;
    let mut found = all_ids(&server, "/me/next").await;
    found.sort_unstable();
    assert_eq!(found, expected);
}

#[tokio::test]
async fn lists_only_walk_their_index() {
    let server = start(1).await;
    let plan = async |sql: &'static str| -> Vec<String> {
        server
            .app
            .db
            .read(move |c| {
                let mut statement = c.prepare(&format!("explain query plan {sql}"))?;
                let count = statement.parameter_count();
                let rows = statement
                    .query_map(rusqlite::params_from_iter(vec![1; count]), |row| row.get(3))?;
                Ok(rows.collect::<rusqlite::Result<_>>()?)
            })
            .await
            .unwrap()
    };
    let item = "SEARCH item USING INTEGER PRIMARY KEY (rowid=?)";
    for (sql, expected) in [
        (
            lists::LISTENING,
            vec![
                "SEARCH progress USING INDEX progress_current (user_id=? AND (listened_at,item_id)<(?,?))",
                item,
            ],
        ),
        (
            lists::FINISHED,
            vec![
                "SEARCH progress USING INDEX progress_finished (user_id=? AND finished_at>? AND (finished_at,item_id)<(?,?))",
                item,
            ],
        ),
        (
            history::SITTINGS,
            vec![
                "SEARCH listening USING INDEX listening_by_item (user_id=? AND item_id=? AND updated_at<?)",
            ],
        ),
        (
            history::SINCE,
            vec!["SEARCH listening USING INDEX listening_by_user (user_id=? AND updated_at>?)"],
        ),
        (
            bookmarks::OF_ITEM,
            vec![
                "SEARCH bookmark USING INDEX sqlite_autoindex_bookmark_1 (user_id=? AND item_id=? AND position_ms>?)",
            ],
        ),
    ] {
        assert_eq!(plan(sql).await, expected);
    }
    let next = plan(lists::NEXT).await;
    assert!(
        next[0].starts_with("SEARCH done USING COVERING INDEX progress_finished (user_id=? "),
        "{next:?}"
    );
    assert!(!next.iter().any(|step| step.contains("SCAN")), "{next:?}");
    // Only the series of one book are sorted, not the list.
    let sorts: Vec<_> = next.iter().filter(|step| step.contains("TEMP")).collect();
    assert_eq!(sorts, ["USE TEMP B-TREE FOR LAST TERM OF ORDER BY"]);
}

// History

#[tokio::test]
async fn a_sitting_ends_after_a_pause_a_jump_or_on_another_device() {
    let server = start(1).await;
    let tablet = sign_in(&server, "tablet").await;
    let start = now_ms() - 5 * HOUR;
    hear(&server, 1, HOUR, start).await;
    // Nine minutes of pause, then the button that goes back 30 seconds.
    hear(&server, 1, HOUR - 20_000, start + 9 * MINUTE).await;
    hear(&server, 1, HOUR + 20_000, start + 9 * MINUTE + 10_000).await;
    // At three times the speed.
    hear(&server, 1, HOUR + 50_000, start + 9 * MINUTE + 20_000).await;
    let body = Some(heard(HOUR + 60_000, start + 9 * MINUTE + 30_000));
    server.call(&tablet, Method::PUT, "/api/v1/me/progress/1", body).await;
    hear(&server, 1, HOUR + 70_000, start + 21 * MINUTE).await;

    let page = get(&server, "/me/history?item=1").await;
    let expected = [
        ("test", 21 * MINUTE - 10_000, 21 * MINUTE, HOUR + 60_000, HOUR + 70_000, 10_000),
        ("tablet", 9 * MINUTE + 20_000, 9 * MINUTE + 30_000, HOUR + 50_000, HOUR + 60_000, 10_000),
        ("test", -10_000, 9 * MINUTE + 20_000, HOUR - 10_000, HOUR + 50_000, 40_000),
    ];
    for (row, (device, started, ended, from, to, listened)) in
        page["items"].as_array().unwrap().iter().zip(expected)
    {
        let expected = json!({ "id": row["id"], "device": device, "started_at": start + started,
            "ended_at": start + ended, "from_ms": from, "to_ms": to, "listened_ms": listened });
        assert_eq!(*row, expected);
    }
    assert_eq!(all_ids(&server, "/me/history?item=1").await, ids(&page));
    assert_eq!(ids(&page).len(), 3);
    assert_eq!(server.get("/api/v1/me/history?item=9").await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn time_goes_to_the_day_of_the_person() {
    let server = start(1).await;
    let offset = 5 * HOUR + 30 * MINUTE;
    // Midnight, today, on the clock of this person.
    let midnight = (now_ms() + offset).div_euclid(DAY) * DAY - offset;
    for (user, from, to, listened) in [
        // Half before midnight, with a pause.
        (LISTENER, -HOUR, HOUR, HOUR),
        (LISTENER, -2 * HOUR, -HOUR, HOUR),
        // Started before the period.
        (LISTENER, -2 * DAY - HOUR, -2 * DAY + HOUR, 2 * HOUR),
        (LISTENER, -3 * DAY, -3 * DAY + HOUR, HOUR),
        (ADMIN, -HOUR, HOUR, HOUR),
    ] {
        let sql = "insert into listening
                       (user_id, item_id, started_at, updated_at, from_ms, to_ms, listened_ms)
                   values (?1, 1, ?2, ?3, 0, 0, ?4)";
        run(&server, sql, params![user, midnight + from, midnight + to, listened]).await;
    }
    put(&server, 1, json!({ "listened_at": midnight - 1, "finished": true })).await;

    let stats = get(&server, "/me/stats?days=3&offset_minutes=330").await;
    let days: Vec<_> =
        stats["days"].as_array().unwrap().iter().map(|day| day["listened_ms"].clone()).collect();
    assert_eq!(days, [HOUR, HOUR + 30 * MINUTE, 30 * MINUTE]);
    assert_eq!((&stats["listened_ms"], &stats["finished"]), (&json!(3 * HOUR), &json!(1)));
    let sql = "select date(?1, 'unixepoch')";
    let seconds = (midnight + offset) / 1000;
    let today = server.app.db.read(move |c| Ok(c.query_row(sql, [seconds], |row| row.get(0))?));
    let today: String = today.await.unwrap();
    assert_eq!(stats["days"][2]["date"], today);
}

#[tokio::test]
async fn statistics_start_empty() {
    let server = start(1).await;
    let stats = get(&server, "/me/stats").await;
    assert_eq!(stats["days"].as_array().unwrap().len(), 30);
    assert_eq!((&stats["listened_ms"], &stats["finished"]), (&json!(0), &json!(0)));
    put(&server, 1, json!({ "listened_at": now_ms() - 2 * DAY, "finished": true })).await;
    assert_eq!(get(&server, "/me/stats?days=1").await["finished"], 0);
}

// Bookmarks

#[tokio::test]
async fn bookmarks_keep_their_notes() {
    let server = start(1).await;
    let call = async |method, uri: &str, body| {
        server.call(&server.listener, method, &format!("/api/v1{uri}"), Some(body)).await
    };
    let list = "/items/1/bookmarks";
    let (status, first) =
        call(Method::POST, list, json!({ "position_ms": HOUR, "note": " Une idée " })).await;
    assert_eq!((status, &first["note"]), (StatusCode::CREATED, &json!("Une idée")));
    // A second tap at the same place has no note: the first one stays.
    let (status, same) = call(Method::POST, list, json!({ "position_ms": HOUR })).await;
    assert_eq!((status, &same), (StatusCode::OK, &first));
    let (_, new) = call(Method::POST, list, json!({ "position_ms": HOUR, "note": "Autre" })).await;
    assert_eq!((&new["id"], &new["note"]), (&first["id"], &json!("Autre")));
    // Beyond the end, as the scan knows it today.
    let mut ids = Vec::new();
    for position in [0, 11 * HOUR, 12 * HOUR] {
        let (status, new) = call(Method::POST, list, json!({ "position_ms": position })).await;
        assert_eq!(status, StatusCode::CREATED);
        ids.push(new["id"].as_i64().unwrap());
    }
    ids.insert(1, 1);
    assert_eq!(all_ids(&server, list).await, ids);
    assert_eq!(get(&server, list).await["items"][3]["position_ms"], 10 * HOUR);

    for (length, expected) in [(2000, StatusCode::OK), (2001, StatusCode::BAD_REQUEST)] {
        let note = json!({ "note": "é".repeat(length) });
        assert_eq!(call(Method::PATCH, "/bookmarks/1", note).await.0, expected);
    }
    let long = json!({ "position_ms": 5, "note": "é".repeat(2001) });
    assert_eq!(call(Method::POST, list, long).await.0, StatusCode::BAD_REQUEST);
    let large = json!({ "note": "a".repeat(70_000) });
    let (status, _) = call(Method::PATCH, "/bookmarks/1", large).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);

    let gone = "/bookmarks/1";
    assert_eq!(call(Method::DELETE, gone, Value::Null).await.0, StatusCode::NO_CONTENT);
    assert_eq!(call(Method::DELETE, gone, Value::Null).await.0, StatusCode::NOT_FOUND);
    let missing = call(Method::POST, "/items/9/bookmarks", json!({ "position_ms": 1 })).await;
    assert_eq!(missing.0, StatusCode::NOT_FOUND);
}

/// Not even an administrator sees where someone else is.
#[tokio::test]
async fn what_a_person_listens_to_is_private() {
    let server = start(2).await;
    let now = now_ms();
    hear(&server, 1, HOUR, now).await;
    put(&server, 2, json!({ "listened_at": now, "finished": true })).await;
    let body = Some(json!({ "position_ms": HOUR, "note": "secret" }));
    let uri = "/api/v1/items/1/bookmarks";
    server.call(&server.listener, Method::POST, uri, body).await;

    let admin = async |method, uri: &str, body| {
        server.call(&server.admin, method, &format!("/api/v1{uri}"), body).await
    };
    let empty = json!({ "items": [], "next": null });
    for (uri, expected) in [
        ("/me/listening", &empty),
        ("/me/finished", &empty),
        ("/me/next", &empty),
        ("/me/history?item=1", &empty),
        ("/items/1/bookmarks", &empty),
        ("/me/progress?items=1,2", &json!([])),
    ] {
        assert_eq!(admin(Method::GET, uri, None).await, (StatusCode::OK, expected.clone()));
    }
    assert_eq!(admin(Method::GET, "/items/1/play", None).await.1["progress"], Value::Null);
    assert_eq!(admin(Method::GET, "/me/stats", None).await.1["listened_ms"], 0);
    for (method, uri) in [
        (Method::DELETE, "/me/progress/1"),
        (Method::DELETE, "/bookmarks/1"),
        (Method::PATCH, "/bookmarks/1"),
        (Method::PUT, "/me/progress/9"),
    ] {
        let body = Some(json!({ "note": "x", "listened_at": now }));
        assert_eq!(admin(method, uri, body).await.0, StatusCode::NOT_FOUND, "{uri}");
    }
    // Two people read one book: each keeps a position.
    admin(Method::PUT, "/me/progress/1", Some(heard(2 * HOUR, now + 5000))).await;
    assert_eq!(position(&server, 1).await, HOUR);
}
