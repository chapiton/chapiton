//! What a client sends after its headers, held back: the server waits for it, and
//! things change meanwhile.
#![allow(clippy::unwrap_used)]

#[path = "common/authenticator.rs"]
mod authenticator;
mod common;

use std::{
    convert::Infallible,
    fs,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::SeqCst},
    },
    time::Duration,
};

use authenticator::{ED25519, Key, ORIGIN};
use axum::{
    body::{Body, Bytes},
    http::{Method, Request, StatusCode},
};
use chapiton::{app::now_ms, body::Patience, http, services::Fixed};
use common::{Answer, Server, addresses};
use futures_util::{Stream, StreamExt, future::join_all, stream};
use http_body_util::BodyExt;
use rusqlite::{Connection, types::Value as Cell};
use serde_json::json;
use tempfile::TempDir;
use tokio::time::sleep;
use tower::ServiceExt;

const PASSWORD: &str = "correct horse";
/// A name that the server could give, for a file that comes from elsewhere.
const BROUGHT: &str = "chapiton-20260102-030405.db";
/// Those that need no account. Only the last one reads no body.
const PUBLIC: [&str; 5] =
    ["/setup", "/session", "/invitation", "/invitation/look", "/passkeys/challenge"];
/// Nothing answers there.
const NOWHERE: &str = "http://127.0.0.1:1";

/// Long before a test gives up, whatever the machine does.
const LONG: Duration = Duration::from_secs(5);

/// The three ways to lose the rights, each with its way back and what is said then.
const LOSSES: [(&str, &str, StatusCode, &str); 3] = [
    (
        "update user set role = 'listener' where id = 1",
        "update user set role = 'admin' where id = 1",
        StatusCode::FORBIDDEN,
        r#"{"error":"not allowed"}"#,
    ),
    (
        "update user set disabled = 1 where id = 1",
        "update user set disabled = 0 where id = 1",
        StatusCode::UNAUTHORIZED,
        r#"{"error":"sign in first","reason":"signed_out"}"#,
    ),
    (
        "update session set expires_at = -expires_at where user_id = 1",
        "update session set expires_at = -expires_at where user_id = 1",
        StatusCode::UNAUTHORIZED,
        r#"{"error":"sign in first","reason":"signed_out"}"#,
    ),
];

async fn run(server: &Server, sql: &str) {
    let sql = sql.to_owned();
    server.app.db.write(move |t| Ok(t.execute_batch(&sql)?)).await.unwrap();
}

/// A server where the administrator has one of each thing. The folder holds the
/// books.
async fn furnished() -> (Server, TempDir) {
    let (server, books) = (Server::start().await, TempDir::new().unwrap());
    let nowhere = NOWHERE.to_owned();
    let audible = Some(nowhere.clone());
    server.app.outside.fix(Fixed { audible, torbox: nowhere, ..Fixed::default() });
    fs::create_dir(books.path().join("new")).unwrap();
    fs::create_dir(books.path().join("old")).unwrap();
    let old = books.path().join("old").display().to_string();
    run(
        &server,
        &format!(
            "insert into library (name, created_at) values ('Livres', 0);
             insert into library_folder (library_id, path) values (1, '{old}');
             insert into item (library_id, folder_id, path, title, sort_title, added_at, duration_ms)
                 values (1, 1, 'a', 'Le Phare', 'phare', 0, 3600000),
                        (1, 1, 'b', 'La Dune', 'dune', 0, 3600000);
             insert into bookmark (user_id, item_id, position_ms, created_at) values (1, 1, 1, 0);
             insert into list (user_id, name, created_at, updated_at) values (1, 'Un jour', 0, 0);
             insert into list_item (list_id, position, item_id) values (1, 1, 1);
             insert into passkey (user_id, credential_id, public_key, algorithm, origin, handle,
                 name, created_at) values (1, x'00', x'00', -8, '', x'00', '', 0);
             insert into request (asin, title, match_key, metadata, created_at, updated_at)
                 values ('B000000001', 'Le Phare', 'phare', '{{}}', 0, 0);
             insert into found_release (request_id, release_key, rank, title, size, indexer,
                 indexer_id, private, link, verdict, reasons)
                 values (1, 'a', 0, 'Le Phare', 1, 'Harbour', 1, 0, '', 'good', '[]');"
        ),
    )
    .await;
    let password = Some(json!({ "new": PASSWORD }));
    let set = server.call(&server.admin, Method::POST, "/api/v1/me/password", password).await;
    assert_eq!(set.0, StatusCode::NO_CONTENT);
    (server, books)
}

/// Sends it as somebody who has this token, from a page at `ORIGIN`.
async fn send(
    server: &Server,
    token: &str,
    method: &Method,
    uri: &str,
    body: impl Stream<Item = Bytes> + Send + 'static,
) -> Answer {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header("host", "books.example.org")
        .header("origin", ORIGIN)
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "application/json")
        .body(Body::from_stream(body.map(Ok::<_, Infallible>)))
        .unwrap();
    let router = http::router(server.app.clone(), vec!["books.example.org".to_owned()]);
    let answer = tokio::time::timeout(LONG, router.oneshot(request)).await;
    let (parts, body) = answer.expect("no answer").unwrap().into_parts();
    let body = body.collect().await.unwrap().to_bytes();
    Answer { status: parts.status, headers: parts.headers, body }
}

/// Sends the start of a body, and the rest once this change is made. Also tells
/// whether the server came to read the rest.
async fn hold_back(
    server: &Server,
    method: &Method,
    uri: &str,
    body: &Bytes,
    change: &'static str,
) -> (Answer, bool) {
    let (start, end) = (body.slice(..body.len() / 2), body.slice(body.len() / 2..));
    let was_read = Arc::new(AtomicBool::new(false));
    let (reads, app) = (Arc::clone(&was_read), server.app.clone());
    let end = stream::once(async move {
        app.db.write(move |t| Ok(t.execute_batch(change)?)).await.unwrap();
        reads.store(true, SeqCst);
        end
    });
    let body = stream::iter([start]).chain(end);
    let answer = send(server, &server.admin, method, uri, body).await;
    (answer, was_read.load(SeqCst))
}

/// Every row, and the name of every other file.
fn content(server: &Server) -> Vec<String> {
    let connection = Connection::open(server.dir.path().join("test.db")).unwrap();
    let sql = "select name from pragma_table_list where schema = 'main'
                   and type in ('table', 'shadow') order by name";
    let mut tables = connection.prepare(sql).unwrap();
    let tables = tables.query_map([], |row| row.get::<_, String>(0)).unwrap();
    let mut content = Vec::new();
    for table in tables.map(Result::unwrap) {
        let mut rows = connection.prepare(&format!("select * from [{table}]")).unwrap();
        let count = rows.column_count();
        let rows = rows.query_map([], |row| {
            let cells = (0..count).map(|index| row.get::<_, Cell>(index));
            Ok(format!("{table} {:?}", cells.collect::<rusqlite::Result<Vec<_>>>()?))
        });
        content.extend(rows.unwrap().map(Result::unwrap));
    }
    content.extend(files(server));
    content
}

/// Those beside the database.
fn files(server: &Server) -> Vec<String> {
    let mut files = Vec::new();
    for folder in ["backups", "covers"].map(|name| server.dir.path().join(name)) {
        for file in fs::read_dir(folder).into_iter().flatten() {
            files.push(file.unwrap().path().display().to_string());
        }
    }
    files.sort();
    files
}

fn picture() -> Vec<u8> {
    let mut jpeg = Vec::new();
    let encoder = jpeg_encoder::Encoder::new(&mut jpeg, 80);
    encoder.encode(&[200; 3 * 16 * 16], 16, 16, jpeg_encoder::ColorType::Rgb).unwrap();
    jpeg
}

/// With the numbers and the names that `furnished` gives.
fn uri_of(path: &str) -> String {
    let name = if path.starts_with("/backups") { BROUGHT } else { "prowlarr" };
    let path = path.replace("{id}", "1").replace("{item}", "1").replace("{name}", name);
    format!("/api/v1{path}")
}

/// Every address that reads what somebody who is signed in sends, with a body that it
/// takes and what it answers then. A new one goes here.
async fn with_a_body(server: &Server, books: &TempDir) -> Vec<(Method, &'static str, Bytes, u16)> {
    let folder = |name: &str| books.path().join(name).display().to_string();
    let proof = server
        .call(&server.admin, Method::POST, "/api/v1/me/passkeys/challenge", Some(json!({})))
        .await;
    let passkey = Key::new(ED25519).create(&proof.1["challenge"]);
    let (status, backup) = server.call(&server.admin, Method::POST, "/api/v1/backups", None).await;
    assert_eq!(status, StatusCode::CREATED);
    let backup = server.dir.path().join("backups").join(backup["name"].as_str().unwrap());
    let start = now_ms() - 1000;
    let report = |at: i64| json!({ "item_id": 1, "position_ms": at, "listened_at": start + at, "listened_ms": 9 });
    let audiobookshelf = json!({
        "address": NOWHERE, "token": "a", "people": [{ "id": "zoe", "account": 1 }],
    });
    let prowlarr = json!({ "address": NOWHERE, "key": "a" });
    let (post, put, patch) = (Method::POST, Method::PUT, Method::PATCH);
    let json = [
        // Of everybody.
        (&post, "/me/proof", json!({ "password": PASSWORD }), 204),
        (&post, "/me/password", json!({ "current": PASSWORD, "new": "another one" }), 204),
        (&post, "/me/passkeys", passkey, 201),
        (&patch, "/me/passkeys/{id}", json!({ "name": "Phone" }), 200),
        (&post, "/items/{id}/bookmarks", json!({ "position_ms": 5 }), 201),
        (&patch, "/bookmarks/{id}", json!({ "note": "here" }), 200),
        (&put, "/me/progress", json!({ "reports": [report(100)] }), 200),
        (&put, "/me/progress/{item}", report(200), 200),
        (&post, "/lists", json!({ "name": "Plus tard" }), 201),
        (&patch, "/lists/{id}", json!({ "name": "Demain" }), 200),
        (&post, "/lists/{id}/items", json!({ "item": 2 }), 201),
        (&patch, "/lists/{id}/items/{item}", json!({ "before": null }), 204),
        (&post, "/requests", json!({ "asin": "B000000001" }), 200),
        // Of the administrators.
        (&post, "/users", json!({ "name": "Zoé", "password": PASSWORD, "role": "listener" }), 201),
        (&patch, "/users/{id}", json!({ "name": "Nina" }), 200),
        // Another program does not answer, once it is allowed to ask.
        (&post, "/import/audiobookshelf", audiobookshelf.clone(), 502),
        (&post, "/import/audiobookshelf/look", audiobookshelf, 502),
        (&patch, "/items/{id}", json!({ "title": "Le Givre" }), 200),
        (&put, "/items/{id}/chapters", json!([{ "start_ms": 0, "title": "Un" }]), 204),
        (&post, "/libraries", json!({ "name": "Contes", "folders": [folder("new")] }), 201),
        (&patch, "/libraries/{id}", json!({ "name": "Romans" }), 200),
        (&post, "/libraries/{id}/accept", json!({ "folder": folder("old") }), 204),
        (&post, "/services/{name}/test", prowlarr.clone(), 200),
        (&put, "/services/{name}", prowlarr, 200),
        (&put, "/requests/settings", json!({ "max_waiting": 3 }), 200),
        (&put, "/requests/trackers", json!({ "name": "Harbour" }), 502),
        (&post, "/requests/{id}/refuse", json!({ "word": "No" }), 204),
        // Nothing waits for these any more, which is said to those who may know it.
        (&post, "/requests/{id}/releases", json!({ "key": "a" }), 409),
        (&post, "/requests/{id}/confirm", json!({ "key": "a" }), 409),
        (&post, "/requests/{id}/next", json!({ "key": "a" }), 409),
        (&patch, "/backups", json!({ "keep": 3 }), 204),
    ];
    let json = json.into_iter().map(|(method, path, body, status)| {
        (method.clone(), path, Bytes::from(body.to_string()), status)
    });
    let files = [
        (put.clone(), "/items/{id}/cover", picture().into(), 200),
        (put.clone(), "/backups/{name}", fs::read(backup).unwrap().into(), 201),
    ];
    // The last one: it goes away by itself with the rights of whoever made it.
    let invitation = json!({ "name": "Max" }).to_string().into();
    let invitation = (post.clone(), "/invitations", invitation, 201);
    json.chain(files).chain([invitation]).collect()
}

/// A client sends the end of its request when it wants. Whoever was signed out or lost their
/// rights meanwhile changes nothing, wherever they send it.
#[tokio::test]
async fn whoever_lost_their_rights_meanwhile_changes_nothing() {
    let (server, books) = furnished().await;
    let all = with_a_body(&server, &books).await;
    let mut before = content(&server);
    for (method, path, body, status) in &all {
        for (lose, regain, refused, said) in LOSSES {
            let (answer, was_read) = hold_back(&server, method, &uri_of(path), body, lose).await;
            assert!(was_read, "{method} {path} does not read it");
            assert_eq!(answer.status, refused, "{method} {path}: {lose}: {}", answer.json());
            assert_eq!(answer.body, said, "{method} {path}: {lose}");
            run(&server, regain).await;
            let now = content(&server);
            let differs = before.iter().zip(&now).find(|(before, now)| before != now);
            assert!(differs.is_none(), "{method} {path}: {lose}: {differs:?}");
            assert_eq!(before.len(), now.len(), "{method} {path}: {lose}");
        }
        // The same body, from somebody who is still there.
        let (answer, _) = hold_back(&server, method, &uri_of(path), body, "").await;
        assert_eq!(answer.status.as_u16(), *status, "{method} {path}: {}", answer.json());
        let after = content(&server);
        assert!(*status > 201 || path.ends_with("/test") || after != before, "{method} {path}");
        before = after;
    }

    // Whoever adds an address that reads a body adds it above.
    let (mut others, body) = (0, Bytes::from_static(b"{}"));
    for address in addresses().iter().filter(|one| !PUBLIC.contains(&one.path.as_str())) {
        for method in address.methods.iter().filter(|method| **method != Method::GET) {
            if all.iter().any(|(known, path, ..)| (known, *path) == (method, &address.path)) {
                continue;
            }
            // Something that does not exist, or a backup would come back.
            let uri = uri_of(&address.path).replace("/1", "/99").replace(BROUGHT, "a.db");
            let (answer, was_read) = hold_back(&server, method, &uri, &body, "").await;
            assert!(!was_read, "{method} {uri} reads a body: {}", answer.json());
            others += 1;
        }
    }
    assert!(others > 10, "{others}: the search is broken");
}

/// Whoever may send a file or a word may also send nothing more, on any address.
#[tokio::test]
async fn a_body_that_does_not_come_is_given_up() {
    let (mut server, books) = furnished().await;
    let mut all = with_a_body(&server, &books).await;
    all.extend(PUBLIC[..4].iter().map(|path| (Method::POST, *path, Bytes::from_static(b"{}"), 0)));
    let moment = Duration::from_millis(50);
    server.app.patience = Patience { body: moment, piece: moment, ..Patience::default() };
    let before = content(&server);
    let requests = all.iter().map(|(method, path, body, _)| {
        let body = stream::iter([body.slice(..1)]).chain(stream::pending());
        let (server, uri) = (&server, uri_of(path));
        async move { (path, send(server, &server.admin, method, &uri, body).await) }
    });
    for (path, answer) in join_all(requests).await {
        assert_eq!(answer.status, StatusCode::REQUEST_TIMEOUT, "{path}: {}", answer.json());
        let said = json!({ "error": "the request came too slowly: send it again" });
        assert_eq!(answer.json(), said, "{path}");
    }
    assert_eq!(content(&server), before);
}

/// The time grows with what came: a phone on a bad network, or a backup of several
/// GB, only has to go on.
#[tokio::test]
async fn a_slow_body_has_the_time_that_it_needs() {
    let mut server = Server::start().await;
    let mut send = async |body: Duration, piece: Duration, count: u64, size: usize, all: u64| {
        server.app.patience = Patience { body, piece, ..Patience::default() };
        // At once for the first one, then these milliseconds in all.
        let pieces = stream::iter(0..count).then(move |index| async move {
            let pause = if index == 0 { 0 } else { all / (count - 1) };
            sleep(Duration::from_millis(pause)).await;
            Bytes::from(vec![b' '; size])
        });
        let body = pieces.chain(stream::iter([Bytes::from_static(b"{\"name\": \"Un jour\"}")]));
        send(&server, &server.admin, &Method::POST, "/api/v1/lists", body).await.status
    };
    let (short, long) = (Duration::from_millis(100), Duration::from_secs(9));
    assert_eq!(send(short, long, 7, 1024, 300).await, StatusCode::CREATED);
    // The answer comes long before the end, or a computer that stops for a moment would
    // find the rest there. First with nearly nothing.
    assert_eq!(send(short, long, 31, 1, 3000).await, StatusCode::REQUEST_TIMEOUT);
    // It came fast, then it stopped.
    assert_eq!(send(long, short, 2, 4096, 3000).await, StatusCode::REQUEST_TIMEOUT);
}

/// The server does not even read what they send.
#[tokio::test]
async fn whoever_may_not_ask_is_told_before_they_sent_anything() {
    let server = Server::start().await;
    let mut refused = 0;
    for address in addresses().iter().filter(|one| !PUBLIC.contains(&one.path.as_str())) {
        for method in address.methods.iter().filter(|method| **method != Method::GET) {
            let people =
                [("nobody", StatusCode::UNAUTHORIZED), (&server.listener, StatusCode::FORBIDDEN)];
            for (token, status) in &people[..1 + usize::from(address.is_for_admins)] {
                let never = stream::poll_fn(|_| panic!("it is read"));
                let answer = send(&server, token, method, &uri_of(&address.path), never).await;
                assert_eq!(answer.status, *status, "{method} {}", address.path);
                refused += 1;
            }
        }
    }
    assert!(refused > 60, "{refused}: the search is broken");
}
