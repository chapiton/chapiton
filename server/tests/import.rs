#![allow(clippy::unwrap_used)]

mod common;

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    Json, Router,
    body::{Body, Bytes},
    extract::{Request, State},
    http::{Method, StatusCode},
    response::{Html, IntoResponse, Redirect, Response},
};
use chapiton::{
    Result,
    app::now_ms,
    import::{self, KIND, matching},
    jobs::{self, Rules, Stop, Task},
    metadata::{self, Metadata, Volume},
};
use common::{ADMIN, LISTENER, Server};
use futures_util::{FutureExt, StreamExt};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use tokio::sync::Notify;
use tower::ServiceExt;

const SECOND: i64 = 1000;
const MINUTE: i64 = 60 * SECOND;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;

/// A day of 2024.
const fn day(number: i64) -> i64 {
    1_704_067_200_000 + number * DAY
}

const TOKEN: &str = "a-token-that-nobody-may-see";
const IMPORT: &str = "/api/v1/import/audiobookshelf";
const LOOK: &str = "/api/v1/import/audiobookshelf/look";

/// What the fake server does instead of its usual answer.
#[derive(Clone)]
enum Trouble {
    Status(u16),
    Page,
    Answer(Value),
    /// The connection ends in the middle.
    Cut,
    /// A piece after the other, for ever.
    Endless,
    /// The same path on another server.
    Elsewhere(String),
    /// Says that it was asked, then waits before it answers this.
    Held(Value, Arc<[Notify; 2]>),
}

#[derive(Default)]
struct Shelf {
    /// With their positions and bookmarks.
    people: Vec<Value>,
    libraries: Vec<Value>,
    /// By library.
    books: HashMap<String, Vec<Value>>,
    /// By path.
    troubles: HashMap<String, Trouble>,
    /// Smaller than what is asked for, if not 0.
    page: usize,
    same_page_again: bool,
    /// Method, path, and whether the token came with it.
    asked: Vec<(Method, String, bool)>,
}

/// A small Audiobookshelf.
struct Fake {
    address: String,
    shelf: Arc<Mutex<Shelf>>,
}

impl Fake {
    /// With a library called "main" that has these books.
    async fn start(books: Vec<Value>) -> Self {
        let shelf = Arc::new(Mutex::new(Shelf {
            libraries: vec![json!({ "id": "main", "name": "Livres", "mediaType": "book" })],
            books: HashMap::from([("main".to_owned(), books)]),
            ..Shelf::default()
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let router = Router::new().fallback(answer).with_state(Arc::clone(&shelf));
        tokio::spawn(async move { axum::serve(listener, router).await });
        Self { address, shelf }
    }

    fn change<T>(&self, change: impl FnOnce(&mut Shelf) -> T) -> T {
        change(&mut self.shelf.lock().unwrap())
    }

    fn add_person(&self, id: &str, name: &str, positions: Value, bookmarks: Value) {
        self.change(|shelf| {
            shelf.people.push(json!({
                "id": id, "username": name, "type": "user", "token": "of-someone-else",
                "mediaProgress": positions, "bookmarks": bookmarks, "isActive": true,
            }));
        });
    }

    fn trouble(&self, path: &str, trouble: Trouble) {
        self.change(|shelf| shelf.troubles.insert(path.to_owned(), trouble));
    }

    fn form(&self, people: Value) -> Value {
        json!({ "address": self.address, "token": TOKEN, "people": people })
    }
}

async fn answer(State(shelf): State<Arc<Mutex<Shelf>>>, request: Request) -> Response {
    let mut shelf = shelf.lock().unwrap();
    let path = request.uri().path().to_owned();
    let bearer = format!("Bearer {TOKEN}");
    let signed_in = request.headers().get("authorization").is_some_and(|value| *value == *bearer);
    shelf.asked.push((request.method().clone(), path.clone(), signed_in));
    match shelf.troubles.get(&path) {
        Some(Trouble::Status(code)) => {
            return StatusCode::from_u16(*code).unwrap().into_response();
        }
        Some(Trouble::Page) => return Html("<html>Welcome</html>").into_response(),
        Some(Trouble::Answer(answer)) => return Json(answer).into_response(),
        Some(Trouble::Cut) => {
            let pieces = [Ok(Bytes::from("{\"id\":\"")), Err(std::io::Error::other("cut"))];
            // The first piece leaves while the second one is waited for.
            let pieces = futures_util::stream::iter(pieces).then(async |piece| {
                tokio::task::yield_now().await;
                piece
            });
            return Body::from_stream(pieces).into_response();
        }
        Some(Trouble::Endless) => {
            let pieces = futures_util::stream::repeat(" ").then(async |piece| {
                tokio::task::yield_now().await;
                Ok::<_, std::convert::Infallible>(piece)
            });
            return Body::from_stream(pieces).into_response();
        }
        Some(Trouble::Held(answer, signs)) => {
            let (answer, signs) = (answer.to_string(), Arc::clone(signs));
            return Body::from_stream(futures_util::stream::once(async move {
                signs[0].notify_one();
                signs[1].notified().await;
                Ok::<_, std::convert::Infallible>(answer)
            }))
            .into_response();
        }
        Some(Trouble::Elsewhere(address)) => {
            return Redirect::temporary(&format!("{address}{path}")).into_response();
        }
        None => {}
    }
    if path == "/status" {
        return Json(json!({ "isInit": true, "language": "fr", "serverVersion": "2.30.0" }))
            .into_response();
    }
    if !signed_in {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let parts: Vec<_> = path.trim_start_matches('/').split('/').collect();
    let found = match parts[..] {
        ["api", "users"] => Some(json!({ "users": shelf.people })),
        ["api", "users", id] => shelf.people.iter().find(|person| person["id"] == id).cloned(),
        ["api", "libraries"] => Some(json!({ "libraries": shelf.libraries })),
        ["api", "libraries", id, "items"] => {
            let query = request.uri().query().unwrap_or_default();
            let number = |name: &str| -> usize {
                let value = query.split('&').find_map(|pair| pair.strip_prefix(name)).unwrap();
                value.trim_start_matches('=').parse().unwrap()
            };
            let limit = if shelf.page > 0 { shelf.page } else { number("limit") };
            let page = if shelf.same_page_again { 0 } else { number("page") };
            let books = &shelf.books[id];
            let results: Vec<_> = books.iter().skip(page * limit).take(limit).collect();
            Some(json!({ "results": results, "total": books.len(), "page": page }))
        }
        _ => None,
    };
    found.map_or_else(|| StatusCode::NOT_FOUND.into_response(), |body| Json(body).into_response())
}

/// A book of the fake server, of ten hours.
fn there(id: &str, title: &str, changes: Value) -> Value {
    let mut metadata = json!({
        "title": title, "authorName": "Ada Morel", "seriesName": "", "asin": null, "isbn": null,
        "description": "x".repeat(2000), "publishedYear": "2008", "explicit": false,
    });
    let path = format!("Ada Morel/{title}");
    let mut book = json!({
        "id": id, "libraryId": "main", "path": format!("/audiobooks/{path}"), "relPath": path,
        "isFile": false, "mediaType": "book",
        "media": { "duration": 36_000.4, "numAudioFiles": 1, "tags": ["a"] },
    });
    for (field, value) in changes.as_object().unwrap() {
        match field.as_str() {
            "path" | "relPath" => book[field] = value.clone(),
            "duration" => book["media"][field] = value.clone(),
            _ => metadata[field] = value.clone(),
        }
    }
    book["media"]["metadata"] = metadata;
    book
}

fn at(book: &str, seconds: f64, date: i64) -> Value {
    json!({
        "id": "p", "libraryItemId": book, "episodeId": null, "duration": 36_000.4,
        "progress": 0.1, "currentTime": seconds, "isFinished": false,
        "hideFromContinueListening": false, "lastUpdate": date, "startedAt": date - DAY,
        "finishedAt": null,
        // The documentation says that all of the book comes with it.
        "media": { "tracks": [{ "index": 1, "metadata": { "title": "1", "isFinished": 3 } }] },
    })
}

fn with(mut value: Value, changes: Value) -> Value {
    for (field, change) in changes.as_object().unwrap() {
        value[field] = change.clone();
    }
    value
}

fn mark(book: &str, seconds: i64, note: &str) -> Value {
    json!({ "libraryItemId": book, "title": note, "time": seconds, "createdAt": 5000 })
}

/// A server with one library, whose folder is /media/books.
async fn start() -> Server {
    let server = Server::start().await;
    run(&server, "insert into library (id, name, created_at) values (1, 'Livres', 0)").await;
    run(&server, "insert into library_folder values (1, 1, '/media/books')").await;
    server
}

/// Changes the database behind the back of the server.
async fn run(server: &Server, sql: &str) {
    let sql = sql.to_owned();
    server.app.db.write(move |t| Ok(t.execute_batch(&sql)?)).await.unwrap();
}

/// Adds a book of ten hours by Ada Morel.
async fn here(server: &Server, id: i64, path: &str, title: &str) {
    let new = Metadata {
        title: title.to_owned(),
        authors: vec!["Ada Morel".to_owned()],
        ..Metadata::default()
    };
    here_with(server, id, path, 10 * HOUR, new).await;
}

async fn here_with(server: &Server, id: i64, path: &str, duration: i64, new: Metadata) {
    let path = path.to_owned();
    let write = move |t: &rusqlite::Transaction| -> Result<()> {
        t.execute(
            "insert into item (id, library_id, folder_id, path, title, sort_title, added_at,
                 duration_ms) values (?1, 1, 1, ?2, '', '', 0, ?3)",
            params![id, path, duration],
        )?;
        metadata::write(t, id, &new)
    };
    server.app.db.write(write).await.unwrap();
}

async fn start_import(server: &Server, form: Value) -> (StatusCode, Value) {
    server.call(&server.admin, Method::POST, IMPORT, Some(form)).await
}

/// Does what the runner of the jobs would do.
async fn run_job(server: &Server, stop: Stop) -> Result<()> {
    let sql = "update job set state = 'running' where state = 'queued' returning id, payload";
    let (id, payload): (i64, String) =
        server.app.db.write(|t| Ok(t.query_row(sql, [], |r| Ok((r.get(0)?, r.get(1)?)))?)).await?;
    assert!(!payload.contains(TOKEN) && !payload.contains("127.0.0.1"), "{payload}");
    let payload = serde_json::from_str(&payload)?;
    let task = Task { id, key: String::new(), payload, stop };
    let outcome = (KIND.run)(server.app.clone(), task).await;
    run(server, "update job set state = 'done' where state = 'running'").await;
    outcome
}

async fn last(server: &Server) -> Value {
    server.call(&server.admin, Method::GET, IMPORT, None).await.1
}

/// Brings the person "zoe" of the fake server into the account of the listener.
async fn import(server: &Server, fake: &Fake) -> Value {
    let form = fake.form(json!([{ "id": "zoe", "account": LISTENER }]));
    let (status, started) = start_import(server, form).await;
    assert_eq!((status, &started["state"]), (StatusCode::CREATED, &json!("queued")), "{started}");
    let _ = run_job(server, Stop::default()).await;
    last(server).await
}

async fn progress(server: &Server, item: i64) -> Value {
    let uri = format!("/api/v1/me/progress?items={item}");
    server.get(&uri).await.1[0].clone()
}

/// Everything that belongs to people.
fn dump(server: &Server) -> Vec<String> {
    let connection = Connection::open(server.dir.path().join("test.db")).unwrap();
    let mut rows = Vec::new();
    for sql in [
        "select user_id || '/' || item_id || '/' || position_ms || '/' || listened_at || '/' ||
             started_at || '/' || coalesce(finished_at, '-') || '/' || hidden from progress",
        "select id || '/' || user_id || '/' || item_id || '/' || started_at || '/' || updated_at
             || '/' || from_ms || '/' || to_ms || '/' || listened_ms from listening order by id",
        "select id || '/' || user_id || '/' || item_id || '/' || position_ms || '/' || note || '/'
             || created_at from bookmark order by id",
        "select id || '/' || name || '/' || role || '/' || password from user order by id",
    ] {
        let mut statement = connection.prepare(sql).unwrap();
        let found = statement.query_map([], |row| row.get(0)).unwrap();
        rows.extend(found.collect::<rusqlite::Result<Vec<String>>>().unwrap());
    }
    rows
}

#[tokio::test]
async fn a_look_tells_what_would_come_and_writes_nothing() {
    let server = start().await;
    here(&server, 1, "Ada Morel/Le phare", "Le phare").await;
    let fake = Fake::start(vec![
        there("a", "Le phare", json!({})),
        there("b", "La digue", json!({})),
        there("c", "Un livre à lire", json!({ "duration": 0 })),
    ])
    .await;
    fake.change(|shelf| {
        let podcasts = json!({ "id": "pod", "name": "Émissions", "mediaType": "podcast" });
        shelf.libraries.push(podcasts);
    });
    let positions = json!([
        at("a", 60.0, day(9)),
        at("b", 60.0, day(9)),
        at("a", 0.0, day(9)),
        with(at("x", 60.0, day(9)), json!({ "episodeId": "ep" })),
        null,
    ]);
    fake.add_person("1", "LISTENER", positions, json!([mark("a", 5, ""), mark("b", 5, "")]));
    fake.add_person("2", "Zoé", json!([]), json!(null));
    let before = dump(&server);

    let form = fake.form(json!([]));
    let (status, found) = server.call(&server.admin, Method::POST, LOOK, Some(form)).await;
    assert_eq!(status, StatusCode::OK, "{found}");
    let nothing = json!({ "podcasts": 0, "not_started": 0, "not_here": 0, "bookmarks": 0 });
    assert_eq!(
        found,
        json!({
            "version": "2.30.0",
            "libraries": [
                { "name": "Livres", "podcasts": false, "books": 3, "found": 1, "error": "" },
                { "name": "Émissions", "podcasts": true, "books": 0, "found": 0, "error": "" },
            ],
            "left_out": [
                { "title": "La digue", "author": "Ada Morel", "reason": "not_found" },
                { "title": "Un livre à lire", "author": "Ada Morel", "reason": "no_audio" },
            ],
            "people": [
                {
                    "id": "1", "name": "LISTENER", "account": { "id": LISTENER, "name": "listener" },
                    "positions": 1, "bookmarks": 1, "error": "",
                    "left_out": { "podcasts": 1, "not_started": 1, "not_here": 1, "bookmarks": 1 },
                },
                {
                    "id": "2", "name": "Zoé", "account": null, "positions": 0, "bookmarks": 0,
                    "error": "", "left_out": nothing,
                },
            ],
        })
    );
    assert_eq!(dump(&server), before);
    assert_eq!(last(&server).await, Value::Null);
    let asked = fake.change(|shelf| std::mem::take(&mut shelf.asked));
    assert!(asked.iter().all(|(method, ..)| method == Method::GET), "{asked:?}");
    assert_eq!(asked[0], (Method::GET, "/status".to_owned(), false));
}

#[tokio::test]
async fn an_import_brings_positions_finished_books_and_bookmarks() {
    let server = start().await;
    for (id, title) in [(1, "Le phare"), (2, "La digue"), (3, "La dune"), (4, "Le cap")] {
        here(&server, id, title, title).await;
    }
    let fake = Fake::start(vec![
        there("a", "Le phare", json!({})),
        there("b", "La digue", json!({})),
        there("c", "La dune", json!({})),
        there("d", "Le cap", json!({})),
    ])
    .await;
    let positions = json!([
        at("a", 3600.25, day(100)),
        with(at("b", 36_000.4, day(90)), json!({ "isFinished": true, "finishedAt": day(80) })),
        with(at("c", 50.0, day(70)), json!({ "hideFromContinueListening": true })),
        // Marked as finished without having been listened to here.
        with(at("d", 0.0, day(60)), json!({ "isFinished": true, "finishedAt": null })),
    ]);
    let note = "é".repeat(2000);
    let bookmarks = json!([mark("a", 12, " Le début "), mark("b", 9, &note), mark("gone", 1, "")]);
    fake.add_person("zoe", "Zoé", positions, bookmarks);
    fake.add_person("leo", "Léo", json!([at("a", 30.0, DAY)]), json!([]));

    let account = json!({ "name": "Zoé", "password": "a good password", "role": "listener" });
    let (status, started) =
        start_import(&server, fake.form(json!([{ "id": "zoe", "new": account }]))).await;
    assert_eq!(status, StatusCode::CREATED, "{started}");
    run_job(&server, Stop::default()).await.unwrap();

    let done = last(&server).await;
    assert_eq!((&done["state"], &done["error"]), (&json!("done"), &json!("")), "{done}");
    assert_eq!(done["libraries"][0]["found"], 4);
    assert_eq!(
        done["people"],
        json!([{
            "id": "zoe", "name": "Zoé", "account": 3, "error": "",
            "positions": 4, "positions_unchanged": 0, "bookmarks": 2, "bookmarks_unchanged": 0,
            "left_out": { "podcasts": 0, "not_started": 0, "not_here": 0, "bookmarks": 1 },
        }])
    );

    let sign_in = json!({ "name": "zoe", "password": "a good password", "app": true });
    let (_, signed_in) = server.call("", Method::POST, "/api/v1/session", Some(sign_in)).await;
    let token = signed_in["token"].as_str().unwrap();
    let get = async |uri: &str| server.call(token, Method::GET, uri, None).await.1;
    let listening = get("/api/v1/me/listening").await;
    assert_eq!(listening["items"].as_array().unwrap().len(), 1, "the hidden one is not there");
    assert_eq!(
        listening["items"][0]["progress"],
        json!({
            "item_id": 1, "position_ms": 3_600_250, "listened_at": day(100),
            "started_at": day(99), "finished_at": null,
        })
    );
    let finished = get("/api/v1/me/finished").await;
    let finished: Vec<_> = finished["items"].as_array().unwrap().iter().collect();
    assert_eq!(finished[0]["progress"]["finished_at"], day(80));
    assert_eq!(finished[0]["progress"]["position_ms"], 10 * HOUR, "not beyond the end");
    assert_eq!(finished[1]["progress"]["finished_at"], day(60));
    assert_eq!(get("/api/v1/me/progress?items=3").await[0]["position_ms"], 50 * SECOND);

    let marks = get("/api/v1/items/1/bookmarks").await;
    assert_eq!(marks["items"][0]["note"], "Le début");
    assert_eq!(marks["items"][0]["position_ms"], 12 * SECOND);
    assert_eq!(marks["items"][0]["created_at"], 5000);
    let marks = get("/api/v1/items/2/bookmarks").await;
    assert_eq!(marks["items"][0]["note"].as_str().unwrap().chars().count(), 2000);

    // The place is in the history, but nobody invents hours of listening.
    let history = get("/api/v1/me/history?item=1").await;
    assert_eq!(history["items"][0]["to_ms"], 3_600_250);
    assert_eq!(history["items"][0]["device"], "Audiobookshelf");
    assert!(history["items"][0]["listened_ms"].as_i64().unwrap() <= 5 * SECOND);
    assert_eq!(server.get("/api/v1/me/listening").await.1["items"], json!([]));

    for file in std::fs::read_dir(server.dir.path()).unwrap() {
        let bytes = std::fs::read(file.unwrap().path()).unwrap();
        for secret in [TOKEN, fake.address.trim_start_matches("http://")] {
            assert!(!bytes.windows(secret.len()).any(|part| part == secret.as_bytes()));
        }
    }
}

#[tokio::test]
async fn an_import_made_twice_changes_nothing() {
    let server = start().await;
    for (id, title) in [(1, "Le phare"), (2, "La digue"), (3, "La dune"), (4, "Le cap")] {
        here(&server, id, title, title).await;
    }
    let fake = Fake::start(vec![
        there("a", "Le phare", json!({ "asin": "b0aaaaaaaa" })),
        // The same recording twice, which only the ASIN proves.
        there("a2", "Le phare (copie)", json!({ "asin": "B0AAAAAAAA" })),
        there("b", "La digue", json!({})),
        there("c", "La dune", json!({})),
        there("d", "Le cap", json!({})),
    ])
    .await;
    run(&server, "update item set asin = 'B0AAAAAAAA' where id = 1").await;
    let finished = json!({ "isFinished": true, "finishedAt": day(80) });
    let hidden = json!({ "hideFromContinueListening": true });
    let soon = now_ms() + 30 * SECOND;
    fake.add_person(
        "zoe",
        "Zoé",
        json!([
            at("a", 7200.0, day(100)),
            at("a2", 3600.0, day(50)),
            with(at("b", 600.0, day(90)), finished.clone()),
            with(at("c", 50.0, day(70)), hidden),
            // The clock of that server is a little ahead.
            at("d", 35_999.0, soon),
        ]),
        json!([mark("a", 12, "une"), mark("a2", 12, "autre"), mark("b", 9, "")]),
    );
    let first = import(&server, &fake).await;
    assert_eq!(first["people"][0]["bookmarks"], 2, "{first}");
    assert_eq!(progress(&server, 1).await["position_ms"], 2 * HOUR);
    let before = dump(&server);
    for _ in 0..2 {
        let again = import(&server, &fake).await;
        assert_eq!(again["state"], "done", "{again}");
        assert_eq!(again["people"][0]["positions"], 0, "{again}");
        assert_eq!(again["people"][0]["positions_unchanged"], 5);
        assert_eq!(again["people"][0]["bookmarks"], 0);
        assert_eq!(dump(&server), before);
    }

    // What the person changed here in the meantime stays.
    run(&server, "update progress set hidden = 1 where item_id in (1, 2)").await;
    run(&server, "update bookmark set note = 'la mienne' where item_id = 1").await;
    let before = dump(&server);
    import(&server, &fake).await;
    assert_eq!(dump(&server), before);
}

#[tokio::test]
async fn an_import_never_moves_back_who_listens_here() {
    let server = start().await;
    let books = [(1, "Le phare"), (2, "La digue"), (3, "La dune"), (4, "Le cap"), (5, "Le quai")];
    for (id, title) in books {
        here(&server, id, title, title).await;
    }
    let fake = Fake::start(vec![
        there("a", "Le phare", json!({})),
        there("b", "La digue", json!({})),
        there("c", "La dune", json!({})),
        there("d", "Le cap", json!({})),
        there("e", "Le quai", json!({})),
    ])
    .await;
    let now = now_ms();
    let finished = json!({ "isFinished": true, "finishedAt": now - 9 * DAY });
    fake.add_person(
        "zoe",
        "Zoé",
        json!([
            with(at("a", 7200.0, now - DAY), json!({ "hideFromContinueListening": true })),
            // Touched yesterday, but finished before.
            with(at("b", 36_000.0, now - DAY), finished),
            at("c", 7200.0, now - DAY),
            at("d", 7200.0, now - DAY),
            // A clock that is far ahead proves nothing.
            with(at("e", 7200.0, now + 400 * DAY), json!({ "startedAt": now - 9 * DAY })),
        ]),
        json!([]),
    );
    let hear = async |item: i64, position: i64, at: i64, finished: Option<bool>| {
        let report = json!({ "position_ms": position, "listened_at": at, "listened_ms": MINUTE,
            "finished": finished });
        let uri = format!("/api/v1/me/progress/{item}");
        let status = server.call(&server.listener, Method::PUT, &uri, Some(report)).await.0;
        assert_eq!(status, StatusCode::OK);
    };
    hear(1, HOUR, now - MINUTE, None).await;
    hear(2, HOUR, now - 2 * DAY, None).await;
    hear(3, 9 * HOUR, now - MINUTE, Some(true)).await;
    // This one is older than what happened there.
    hear(4, HOUR, now - 2 * DAY, None).await;
    hear(5, HOUR, now - DAY, None).await;
    let mut before = Vec::new();
    for item in [1, 2, 3, 5] {
        before.push((item, progress(&server, item).await));
    }

    let done = import(&server, &fake).await;
    assert_eq!(done["people"][0]["positions"], 1, "{done}");
    assert_eq!(done["people"][0]["positions_unchanged"], 4);
    for (item, before) in before {
        let after = progress(&server, item).await;
        for field in ["position_ms", "listened_at", "finished_at"] {
            assert_eq!(after[field], before[field], "{item} {field}");
        }
    }
    assert_eq!(progress(&server, 4).await["position_ms"], 2 * HOUR);
    let resume = server.get("/api/v1/me/listening").await.1;
    assert_eq!(resume["items"][0]["id"], 1, "still on the home page");
    // The place on the other server can still be found.
    let history = server.get("/api/v1/me/history?item=1").await.1;
    assert_eq!(history["items"][1]["to_ms"], 2 * HOUR);
}

/// Whoever wants to hear a finished book again says so before listening to it.
#[tokio::test]
async fn a_book_that_is_no_longer_finished_stays_so() {
    let server = start().await;
    let finished = json!({ "isFinished": true, "finishedAt": day(80) });
    // At 0, the book was marked as finished without being heard.
    for (item, position) in [(1, 36_000.4), (2, 0.0)] {
        let title = format!("Livre {item}");
        here(&server, item, &title, &title).await;
        let fake = Fake::start(vec![there("a", &title, json!({}))]).await;
        let position = with(at("a", position, day(90)), finished.clone());
        fake.add_person("zoe", "Zoé", json!([position]), json!([]));
        import(&server, &fake).await;
        assert_eq!(progress(&server, item).await["finished_at"], day(80));

        let report = json!({ "listened_at": now_ms(), "finished": false });
        let uri = format!("/api/v1/me/progress/{item}");
        let (_, before) = server.call(&server.listener, Method::PUT, &uri, Some(report)).await;
        assert_eq!(before["finished_at"], Value::Null, "{before}");
        let done = import(&server, &fake).await;
        assert_eq!(done["people"][0]["positions_unchanged"], 1, "{done}");
        assert_eq!(progress(&server, item).await, before);
    }
}

/// A date that is missing or absurd never wins over what was heard here.
#[tokio::test]
async fn strange_numbers_do_no_harm() {
    let server = start().await;
    for id in 1..=6 {
        here(&server, id, &format!("Livre {id}"), &format!("Livre {id}")).await;
    }
    let books = (1..=6).map(|id| there(&format!("b{id}"), &format!("Livre {id}"), json!({})));
    let fake = Fake::start(books.collect()).await;
    let positions = json!([
        { "libraryItemId": "b1", "currentTime": 60 },
        { "libraryItemId": "b2", "currentTime": "90.5", "lastUpdate": "864000000", "isFinished": 0 },
        at("b3", 60.0, now_ms() + 400 * DAY),
        with(at("b4", 1e300, day(5)), json!({ "startedAt": -1e300, "duration": {} })),
        with(at("b5", -5.0, day(5)), json!({ "isFinished": [true] })),
        with(at("b6", 60.0, day(5)), json!({ "finishedAt": day(3), "startedAt": null })),
        {},
    ]);
    let bookmarks = json!([
        { "libraryItemId": "b1", "title": 7, "time": 1e300 },
        { "libraryItemId": "b1", "title": "Nulle part" },
    ]);
    fake.add_person("zoe", "Zoé", positions, bookmarks);
    let done = import(&server, &fake).await;
    assert_eq!(done["state"], "done", "{done}");
    assert_eq!(done["people"][0]["positions"], 5, "{done}");
    assert_eq!(done["people"][0]["left_out"]["not_started"], 2);
    assert_eq!(done["people"][0]["left_out"]["bookmarks"], 1);
    let of = async |item| progress(&server, item).await;
    assert_eq!(of(1).await["listened_at"], 1);
    assert_eq!(
        (&of(2).await["position_ms"], &of(2).await["listened_at"]),
        (&json!(90_500), &json!(10 * DAY))
    );
    assert!(of(3).await["listened_at"].as_i64().unwrap() <= now_ms());
    assert_eq!(of(4).await["position_ms"], 10 * HOUR);
    assert_eq!(of(6).await["finished_at"], Value::Null, "only a finished book has an end");
    let marks = server.get("/api/v1/items/1/bookmarks").await.1;
    assert_eq!(
        (&marks["items"][0]["note"], marks["items"].as_array().unwrap().len()),
        (&json!("7"), 1)
    );
}

/// A short name for each book there, with the number of the book here.
async fn matched(server: &Server, books: Vec<Value>) -> (Vec<(String, i64)>, Vec<Value>) {
    run(server, "delete from user where id >= 10").await;
    let fake = Fake::start(books.clone()).await;
    let positions: Vec<_> =
        books.iter().map(|book| at(book["id"].as_str().unwrap(), 60.0, day(1))).collect();
    // One person for each book: two books there may be one here.
    let mut people = Vec::new();
    for (position, account) in positions.into_iter().zip(10..) {
        let id = position["libraryItemId"].as_str().unwrap().to_owned();
        run(
            server,
            &format!(
                "insert into user (id, name, key, password, role, created_at)
                 values ({account}, '{id}', '{id}', '', 'listener', 0)"
            ),
        )
        .await;
        fake.add_person(&id, &id, json!([position]), json!([]));
        people.push(json!({ "id": id, "account": account }));
    }
    let (status, started) = start_import(server, fake.form(json!(people))).await;
    assert_eq!(status, StatusCode::CREATED, "{started}");
    run_job(server, Stop::default()).await.unwrap();
    let connection = Connection::open(server.dir.path().join("test.db")).unwrap();
    let mut statement = connection
        .prepare("select key, item_id from progress join user on id = user_id order by user_id")
        .unwrap();
    let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?))).unwrap();
    let left_out = last(server).await["left_out"].as_array().unwrap().clone();
    (rows.map(|row| row.unwrap()).collect(), left_out)
}

#[tokio::test]
async fn books_are_recognised_by_their_best_proof() {
    let server = start().await;
    let known = |title: &str, asin: Option<&str>, isbn: Option<&str>| Metadata {
        title: title.to_owned(),
        authors: vec!["Ada Morel".to_owned(), "Jean Petit".to_owned()],
        asin: asin.map(str::to_owned),
        isbn: isbn.map(str::to_owned),
        ..Metadata::default()
    };
    let hours = 10 * HOUR;
    for (id, path, new) in [
        (1, "x/1", known("Un", Some("B0AAAAAAAA"), None)),
        (2, "x/2", known("Deux", None, Some("978-2-07-036002-4"))),
        (3, "Roman/Ada Morel/Trois", known("trois.mp3", None, None)),
        (4, "Quatre", known("disque 1", None, None)),
        (5, "x/5", known("L'Été : cinq", None, None)),
        // The same title twice: the ASIN, then the path, choose.
        (6, "x/6", known("Six", None, None)),
        (7, "x/7", known("Six", Some("B0CCCCCCCC"), None)),
        (8, "Ada Morel/Huit", known("Huit", Some("B0DDDDDDDD"), None)),
        (9, "x/9", known("Huit", Some("B0DDDDDDDD"), None)),
    ] {
        here_with(&server, id, path, hours, new).await;
    }
    run(&server, "insert into library_folder values (2, 1, '/srv/audio/Ada Morel')").await;
    run(&server, "update item set folder_id = 2 where id = 4").await;

    let elsewhere = |title: &str, extra: Value| {
        with(extra, json!({ "path": format!("/abs/{title}"), "relPath": title }))
    };
    let (found, left_out) = matched(
        &server,
        vec![
            there("asin", "Autre titre", json!({ "asin": " b0aaaaaaaa " })),
            there("isbn", "Autre titre", json!({ "isbn": "2070360024" })),
            // Seen from /data there, and from the folder above here.
            there(
                "above",
                "Rien",
                json!({ "path": "/data/Roman/Ada Morel/Trois", "relPath": "Ada Morel/Trois" }),
            ),
            // Here the folder of the library is the one of the author.
            there(
                "below",
                "Rien",
                json!({ "path": "/data/Ada Morel/Quatre", "relPath": "Ada Morel/Quatre" }),
            ),
            there(
                "title",
                "l’ete, CINQ",
                elsewhere("5", json!({ "authorName": "Paul Durand - traducteur, Ada MOREL" })),
            ),
            there("six", "Six", elsewhere("6", json!({ "asin": "B0CCCCCCCC" }))),
            there(
                "path",
                "Huit",
                json!({ "asin": "B0DDDDDDDD", "path": "/a/Ada Morel/Huit", "relPath": "Ada Morel/Huit" }),
            ),
        ],
    )
    .await;
    let expected = [
        ("asin", 1),
        ("isbn", 2),
        ("above", 3),
        ("below", 4),
        ("title", 5),
        ("six", 7),
        ("path", 8),
    ];
    assert_eq!(found, expected.map(|(name, item)| (name.to_owned(), item)));
    assert_eq!(left_out, Vec::<Value>::new());
}

/// A wrong position in a wrong book is worse than a book that is not found.
#[tokio::test]
async fn a_doubt_is_not_a_match() {
    let server = start().await;
    let by = |title: &str, author: &str| Metadata {
        title: title.to_owned(),
        authors: vec![author.to_owned()],
        ..Metadata::default()
    };
    let volume = |number: &str| Metadata {
        series: vec![Volume { name: "La Route".to_owned(), number: number.to_owned() }],
        ..by("En chemin", "Ada Morel")
    };
    let asin = |asin: &str| Metadata { asin: Some(asin.to_owned()), ..by("Sans", "Personne") };
    let hours = 10 * HOUR;
    for (id, path, duration, new) in [
        (1, "x/1", hours, by("Double", "Ada Morel")),
        (2, "x/2", hours, by("Double", "Ada Morel")),
        (3, "x/3", 7 * HOUR, by("Abrégé", "Ada Morel")),
        (4, "x/4", hours, by("Homonyme", "Jean Petit")),
        (5, "Volume 1", hours, by("Volume 1", "Jean Petit")),
        (6, "x/6", hours, volume("02")),
        (7, "x/7", hours, by("Partagé", "Ada Morel")),
        (8, "x/8", 3 * HOUR, asin("B0AAAAAAAA")),
        (9, "x/9", 0, by("Sans durée", "Ada Morel")),
        (10, "x/10", hours, Metadata { isbn: Some("0000000000".to_owned()), ..by("Zéro", "X") }),
        (11, "x/11", hours, by("Sans auteur", "")),
        (12, "x/12", hours, asin("B0CCCCCCCC")),
        (13, "x/13", hours, asin("B0CCCCCCCC")),
        (14, "x/14", hours, by("Troisième", "Ada Morel")),
        (
            15,
            "Cycle 1",
            hours,
            Metadata { isbn: Some("9782070360024".to_owned()), ..by("Cycle 1", "X") },
        ),
    ] {
        here_with(&server, id, path, duration, new).await;
    }
    let elsewhere = |id: &str, title: &str, extra: Value| {
        let path = json!({ "path": format!("/abs/y/{id}"), "relPath": format!("y/{id}") });
        there(id, title, with(path, extra))
    };
    let (found, left_out) = matched(
        &server,
        vec![
            elsewhere("double", "Double", json!({})),
            elsewhere("abridged", "Abrégé", json!({})),
            // Who is an author here only translated the other one.
            elsewhere(
                "homonym",
                "Homonyme",
                json!({ "authorName": "Ada Morel, Jean Petit - traducteur" }),
            ),
            // "Volume 1" of another series.
            elsewhere(
                "volume",
                "Tome",
                json!({ "path": "/a/B/Volume 1", "relPath": "B/Volume 1" }),
            ),
            elsewhere("number", "En chemin", json!({ "seriesName": "Autre #2, La route #3" })),
            // Two books there have the title of the only one here.
            elsewhere("first", "Partagé", json!({})),
            elsewhere("second", "Partagé", json!({ "duration": 36_100 })),
            elsewhere("asin", "Rien", json!({ "asin": "B0AAAAAAAA" })),
            elsewhere("unknown", "Sans durée", json!({})),
            elsewhere("zeros", "Rien", json!({ "isbn": "0000000000" })),
            elsewhere("nobody", "Sans auteur", json!({ "authorName": null })),
            elsewhere("empty", "", json!({ "path": "", "relPath": "" })),
            // Its title does not choose a third book after two better ones.
            elsewhere("third", "Troisième", json!({ "asin": "B0CCCCCCCC" })),
            // Two volumes there with one number. Only one of them is here.
            elsewhere("cycle1", "Cycle 1", json!({ "isbn": "2070360024" })),
            elsewhere("cycle2", "Cycle 2", json!({ "isbn": "2070360024", "duration": 36_200 })),
        ],
    )
    .await;
    assert_eq!(found, []);
    let reasons: Vec<_> =
        left_out.iter().map(|book| (book["title"].as_str(), book["reason"].as_str())).collect();
    let expected = [
        ("Double", "several"),
        ("Abrégé", "other_duration"),
        ("Homonyme", "not_found"),
        ("Tome", "not_found"),
        ("En chemin", "not_found"),
        ("Rien", "other_duration"),
        ("Sans durée", "other_duration"),
        ("Rien", "not_found"),
        ("Sans auteur", "not_found"),
        ("", "not_found"),
        ("Troisième", "several"),
        ("Cycle 1", "several"),
        ("Cycle 2", "several"),
        ("Partagé", "several"),
        ("Partagé", "several"),
    ];
    assert_eq!(reasons, expected.map(|(title, reason)| (Some(title), Some(reason))));

    // The same number written another way, and a duration that is nearly the same.
    let (found, _) = matched(
        &server,
        vec![elsewhere(
            "number",
            "En chemin",
            json!({ "seriesName": "La route #2", "duration": 36_300 }),
        )],
    )
    .await;
    assert_eq!(found, [("number".to_owned(), 6)]);
}

#[tokio::test]
async fn every_page_of_a_library_is_read_and_no_more() {
    let server = start().await;
    here(&server, 1, "x", "Livre 449").await;
    let books = (0..450).map(|n| there(&format!("b{n}"), &format!("Livre {n}"), json!({})));
    let fake = Fake::start(books.collect()).await;
    let look = async || {
        let form = Some(fake.form(json!([])));
        server.call(&server.admin, Method::POST, LOOK, form).await.1
    };
    let pages = || {
        let asked = fake.change(|shelf| std::mem::take(&mut shelf.asked));
        asked.iter().filter(|(_, path, _)| path.ends_with("/items")).count()
    };
    let found = look().await;
    assert_eq!((&found["libraries"][0]["books"], pages()), (&json!(450), 3), "{found}");
    assert_eq!(found["libraries"][0]["found"], 1);
    assert_eq!(found["left_out"].as_array().unwrap().len(), 200);
    // A server that gives smaller pages, then one that always gives the first.
    fake.change(|shelf| shelf.page = 100);
    assert_eq!((&look().await["libraries"][0]["books"], pages()), (&json!(450), 5));
    fake.change(|shelf| shelf.same_page_again = true);
    assert_eq!((&look().await["libraries"][0]["books"], pages()), (&json!(100), 2));
}

#[tokio::test]
async fn what_is_wrong_is_said_in_plain_words() {
    let server = start().await;
    let fake = Fake::start(Vec::new()).await;
    fake.add_person("zoe", "Zoé", json!([]), json!([]));
    let accounts = dump(&server);
    let account = json!({ "name": "Zoé", "password": "a good password", "role": "listener" });
    let form = fake.form(json!([{ "id": "zoe", "new": account }]));
    let is_said = async |uri: &str, form: &Value, code: u16, words: &str| {
        let (status, answer) =
            server.call(&server.admin, Method::POST, uri, Some(form.clone())).await;
        let error = answer["error"].as_str().unwrap_or_default();
        assert_eq!(status.as_u16(), code, "{answer}");
        assert!(error.contains(words), "{error} / {words}");
        assert!(!error.contains(TOKEN) && !error.contains("127.0.0.1"), "{error}");
    };

    for (address, words) in [
        ("", "write the address"),
        ("ftp://example.org", "write the address"),
        ("http://", "write the address"),
        ("http://zoe:secret@example.org", "write the address"),
        ("file:///etc/passwd", "write the address"),
    ] {
        is_said(LOOK, &with(form.clone(), json!({ "address": address })), 400, words).await;
    }
    for token in ["", " ", "two words", "é\n"] {
        is_said(LOOK, &with(form.clone(), json!({ "token": token })), 400, "token").await;
    }
    // Nothing listens there.
    let nobody = with(form.clone(), json!({ "address": "127.0.0.1:1" }));
    is_said(LOOK, &nobody, 502, "no connection").await;
    is_said(LOOK, &with(form.clone(), json!({ "token": "wrong" })), 502, "refuses").await;

    use Trouble::{Answer, Cut, Elsewhere, Page, Status};
    for (path, trouble, words) in [
        ("/status", Status(404), "no Audiobookshelf"),
        ("/status", Page, "no Audiobookshelf"),
        ("/status", Answer(json!({ "success": true })), "no Audiobookshelf"),
        ("/api/users", Status(403), "administrator"),
        ("/api/users", Status(500), "error 500"),
        ("/api/users", Page, "version"),
        ("/api/users", Answer(json!([])), "version"),
        ("/api/users", Answer(json!({ "people": [] })), "version"),
        ("/api/users", Answer(json!({ "users": 3 })), "version"),
        ("/api/users", Cut, "in the middle"),
    ] {
        fake.trouble(path, trouble);
        is_said(LOOK, &form, 502, words).await;
        // Nothing was created for an import that cannot start.
        is_said(IMPORT, &form, 502, words).await;
        fake.change(|shelf| shelf.troubles.clear());
    }
    // As from http to https: the token stays here, and would be missing there.
    let front = Fake::start(Vec::new()).await;
    front.trouble("/status", Elsewhere(fake.address.clone()));
    front.trouble("/api/users", Elsewhere(fake.address.clone()));
    let moved = with(form.clone(), json!({ "address": front.address }));
    is_said(LOOK, &moved, 502, "without /login").await;
    is_said(IMPORT, &moved, 502, "leads to another one").await;
    // Something else that says yes to everything.
    fake.trouble("/status", Answer(json!({ "isInit": false })));
    is_said(LOOK, &form, 502, "no Audiobookshelf").await;
    fake.change(|shelf| shelf.troubles.clear());
    for (path, trouble, words) in [
        ("/api/libraries", Answer(json!({})), "version"),
        ("/api/libraries/main/items", Answer(json!({ "items": [] })), "version"),
        ("/api/libraries/main/items", Cut, "in the middle"),
    ] {
        fake.trouble(path, trouble);
        is_said(LOOK, &form, 502, words).await;
        fake.change(|shelf| shelf.troubles.clear());
    }
    // One person who cannot be read does not hide the others.
    fake.add_person("leo", "Léo", json!([]), json!([]));
    fake.trouble("/api/users/zoe", Answer(json!({ "id": "zoe", "username": "Zoé" })));
    let (_, found) = server.call(&server.admin, Method::POST, LOOK, Some(form)).await;
    assert!(found["people"][0]["error"].as_str().unwrap().contains("version"), "{found}");
    assert_eq!(found["people"][1]["error"], "");
    assert_eq!(dump(&server), accounts);
}

/// Never cut: another book may begin with the same words.
#[tokio::test]
async fn what_cannot_be_read_is_left_out_and_said() {
    let server = start().await;
    let long = |characters: usize| "é".repeat(characters);
    here(&server, 1, "Le phare", "Le phare").await;
    here(&server, 2, "x", &long(500)).await;
    let nameless = |title: &str, id: Value| with(there("", title, json!({})), json!({ "id": id }));
    let fake = Fake::start(vec![
        there("a", "Le phare", json!({ "description": long(300_000) })),
        // As long as it may be.
        there("b", &long(500), json!({})),
        there("title", &long(501), json!({})),
        there("path", "Chemin", json!({ "path": long(5000) })),
        there("isbn", "Numéro", json!({ "isbn": "9".repeat(300_000) })),
        nameless("Sans numéro", json!(null)),
        nameless("Sans numéro non plus", json!("")),
        nameless("Long numéro", json!(long(101))),
        nameless("Autre long numéro", json!(long(102))),
    ])
    .await;
    fake.change(|shelf| {
        shelf.libraries.push(json!({ "id": "x", "name": long(201), "mediaType": "book" }));
        shelf.libraries.push(json!({ "name": "Sans numéro", "mediaType": "book" }));
    });
    let positions = json!([
        at("a", 60.0, day(1)),
        at("b", 60.0, day(1)),
        at("title", 60.0, day(1)),
        at(&long(101), 60.0, day(1)),
        with(at("a", 90.0, day(2)), json!({ "episodeId": long(101) })),
    ]);
    fake.add_person("zoe", "Zoé", positions, json!([mark("a", 5, &long(2001)), mark("a", 6, "")]));
    fake.add_person("leo", &long(201), json!([at("a", 60.0, day(1))]), json!([]));
    fake.add_person("", "Sans numéro", json!([]), json!([]));

    let form = fake.form(json!([
        { "id": "zoe", "account": LISTENER },
        { "id": "leo", "account": ADMIN },
    ]));
    let (_, found) = server.call(&server.admin, Method::POST, LOOK, Some(form.clone())).await;
    let begins = |text: &Value, characters: usize| {
        let whole = format!("{}…", long(characters));
        assert_eq!(text.as_str(), Some(whole.as_str()));
    };
    assert_eq!(
        (&found["libraries"][0]["books"], &found["libraries"][0]["found"]),
        (&json!(9), &json!(2))
    );
    let left_out = found["left_out"].as_array().unwrap();
    let mut titles: Vec<_> = left_out.iter().map(|book| book["title"].as_str().unwrap()).collect();
    titles.sort_unstable();
    assert_eq!(titles.len(), 7, "{found}");
    assert_eq!(
        titles[..6],
        [
            "Autre long numéro",
            "Chemin",
            "Long numéro",
            "Numéro",
            "Sans numéro",
            "Sans numéro non plus"
        ]
    );
    begins(&json!(titles[6]), 500);
    assert!(left_out.iter().all(|book| book["reason"] == "unreadable"), "{found}");
    begins(&found["libraries"][1]["name"], 200);
    let error = |value: &Value| value["error"].as_str().unwrap().to_owned();
    assert!(error(&found["libraries"][1]).contains("too long"), "{found}");
    assert!(error(&found["libraries"][2]).contains("no number"), "{found}");
    assert_eq!(
        (&found["people"][0]["positions"], error(&found["people"][0])),
        (&json!(2), String::new())
    );
    assert_eq!(
        found["people"][0]["left_out"],
        json!({ "podcasts": 1, "not_started": 0, "not_here": 2, "bookmarks": 1 })
    );
    assert!(error(&found["people"][1]).contains("too long"), "{found}");
    assert!(error(&found["people"][2]).contains("no number"), "{found}");

    let (status, started) = start_import(&server, form).await;
    assert_eq!(status, StatusCode::CREATED, "{started}");
    assert!(run_job(&server, Stop::default()).await.is_err());
    let done = last(&server).await;
    assert_eq!(done["left_out"].as_array().unwrap().len(), 7);
    assert_eq!(done["people"][0]["positions"], 2, "{done}");
    assert_eq!(
        (&done["people"][1]["positions"], error(&done["people"][1])),
        (&json!(0), error(&found["people"][1]))
    );
    assert_eq!(server.get("/api/v1/me/progress?items=2").await.1[0]["position_ms"], MINUTE);
}

/// A server that sends one byte from time to time never seems to be gone.
#[tokio::test]
async fn a_look_ends_even_if_the_other_server_does_not() {
    let server = start().await;
    let fake = Fake::start(Vec::new()).await;
    fake.trouble("/api/users", Trouble::Endless);
    let form = serde_json::from_value(fake.form(json!([]))).unwrap();
    let error = import::look(&server.app, &form, Duration::from_millis(100)).await.err().unwrap();
    assert!(error.to_string().contains("too slow"), "{error}");
}

#[tokio::test]
async fn an_import_that_cannot_start_creates_no_account() {
    let server = start().await;
    let fake = Fake::start(Vec::new()).await;
    for id in ["zoe", "leo"] {
        fake.add_person(id, id, json!([]), json!([]));
    }
    let new = |name: &str, password: &str| json!({ "name": name, "password": password, "role": "listener" });
    let good = new("Zoé", "a good password");
    let before = dump(&server);
    for (people, code) in [
        (json!([]), 400),
        (json!([{ "id": "zoe" }]), 400),
        (json!([{ "id": "zoe", "account": LISTENER, "new": good }]), 400),
        (json!([{ "id": "zoe", "new": good }, { "id": "zoe", "account": LISTENER }]), 400),
        (json!([{ "id": "zoe", "new": good }, { "id": "leo", "new": new("Léo", "short") }]), 400),
        (json!([{ "id": "zoe", "new": good }, { "id": "leo", "account": 99 }]), 400),
        // Their positions would mix.
        (json!([{ "id": "zoe", "account": ADMIN }, { "id": "leo", "account": ADMIN }]), 400),
        (json!([{ "id": "zoe", "new": good }, { "id": "nobody", "account": LISTENER }]), 400),
        (
            json!([{ "id": "zoe", "new": good }, { "id": "leo", "new": new("ADMIN", "a good password") }]),
            409,
        ),
    ] {
        let (status, answer) = start_import(&server, fake.form(people)).await;
        assert_eq!(status.as_u16(), code, "{answer}");
        assert_eq!(dump(&server), before);
    }
    assert_eq!(last(&server).await, Value::Null);

    // Two at once: one of them waits, and the other one creates nothing.
    let forms = [("zoe", "Zoé"), ("leo", "Léo")]
        .map(|(id, name)| fake.form(json!([{ "id": id, "new": new(name, "a good password") }])));
    let [first, second] = forms.map(|form| start_import(&server, form));
    let (first, second) = tokio::join!(first, second);
    let mut codes = [first.0.as_u16(), second.0.as_u16()];
    codes.sort_unstable();
    assert_eq!(codes, [201, 409]);
    assert_eq!(dump(&server).len(), before.len() + 1);
    // The one that waits still has its token.
    run_job(&server, Stop::default()).await.unwrap();
    let done = last(&server).await;
    assert_eq!((&done["state"], &done["people"][0]["account"]), (&json!("done"), &json!(3)));
}

#[tokio::test]
async fn what_stops_in_the_middle_can_be_done_again() {
    let server = start().await;
    here(&server, 1, "Le phare", "Le phare").await;
    let fake = Fake::start(vec![there("a", "Le phare", json!({}))]).await;
    for id in ["zoe", "leo", "max"] {
        fake.add_person(id, id, json!([at("a", 60.0, day(1))]), json!([mark("a", 5, id)]));
    }
    run(&server, "insert into user values (3, 'max', 'max', '', 'listener', 0, 0)").await;
    let people = json!([
        { "id": "zoe", "account": ADMIN },
        { "id": "leo", "account": LISTENER },
        { "id": "max", "account": 3 },
    ]);
    let positions = || dump(&server).iter().filter(|row| row.contains("/60000/")).count();

    // The connection is cut while the second person is read.
    fake.trouble("/api/users/leo", Trouble::Cut);
    assert_eq!(start_import(&server, fake.form(people.clone())).await.0, StatusCode::CREATED);
    assert!(run_job(&server, Stop::default()).await.is_err());
    let cut = last(&server).await;
    assert_eq!(cut["state"], "failed");
    assert!(cut["error"].as_str().unwrap().contains("in the middle"), "{cut}");
    assert_eq!(cut["people"][1]["error"], cut["error"]);
    let brought: Vec<_> = (0..3).map(|n| cut["people"][n]["positions"].clone()).collect();
    assert_eq!(brought, [1, 0, 1], "the others moved in");
    assert_eq!(progress(&server, 1).await, Value::Null);

    // The server stops before the import has started: the token is lost.
    fake.change(|shelf| shelf.troubles.clear());
    assert_eq!(start_import(&server, fake.form(people.clone())).await.0, StatusCode::CREATED);
    assert_eq!(start_import(&server, fake.form(people.clone())).await.0, StatusCode::CONFLICT);
    let again = chapiton::app::App::new(server.app.db.clone(), server.dir.path());
    let task = Task { id: 2, key: String::new(), payload: json!([]), stop: Stop::default() };
    assert!((KIND.run)(again, task).await.is_err());
    run(&server, "update job set state = 'failed' where state = 'queued'").await;
    let lost = last(&server).await;
    assert_eq!(lost["state"], "failed");
    assert!(lost["error"].as_str().unwrap().contains("start it again"), "{lost}");

    // Somebody cancels it.
    assert_eq!(start_import(&server, fake.form(people.clone())).await.0, StatusCode::CREATED);
    let stop = Stop::default();
    stop.now();
    assert!(run_job(&server, stop).await.is_err());
    assert_eq!(last(&server).await["state"], "failed");

    // The runner gave up on it, and it could not say so itself.
    assert_eq!(start_import(&server, fake.form(people.clone())).await.0, StatusCode::CREATED);
    run(&server, "update job set state = 'running' where state = 'queued'").await;
    assert_eq!(last(&server).await["state"], "running");
    run(&server, "update job set state = 'failed', error = 'too long' where state = 'running'")
        .await;
    let late = last(&server).await;
    assert_eq!((&late["state"], &late["error"]), (&json!("failed"), &json!("too long")));

    assert_eq!(start_import(&server, fake.form(people)).await.0, StatusCode::CREATED);
    run_job(&server, Stop::default()).await.unwrap();
    let done = last(&server).await;
    assert_eq!((&done["state"], &done["error"]), (&json!("done"), &json!("")));
    let brought: Vec<_> = (0..3).map(|n| done["people"][n]["positions"].clone()).collect();
    assert_eq!(brought, [0, 1, 0], "{done}");
    assert_eq!(positions(), 6, "one position and one sitting for each");
}

#[tokio::test]
async fn an_account_removed_meanwhile_does_not_stop_the_others() {
    let server = start().await;
    here(&server, 1, "Le phare", "Le phare").await;
    let fake = Fake::start(vec![there("a", "Le phare", json!({}))]).await;
    for id in ["max", "zoe"] {
        fake.add_person(id, id, json!([at("a", 60.0, day(1))]), json!([]));
    }
    run(&server, "insert into user values (3, 'max', 'max', '', 'listener', 0, 0)").await;
    let people = json!([{ "id": "max", "account": 3 }, { "id": "zoe", "account": LISTENER }]);
    assert_eq!(start_import(&server, fake.form(people)).await.0, StatusCode::CREATED);
    // Another one comes, even in the same millisecond.
    run(&server, "delete from user where id = 3").await;
    let nina = "insert into user (name, key, password, role, created_at)
         values ('nina', 'nina', '', 'listener', 0)";
    run(&server, nina).await;
    assert!(run_job(&server, Stop::default()).await.is_err());
    let done = last(&server).await;
    assert_eq!(done["state"], "failed");
    assert!(done["people"][0]["error"].as_str().unwrap().contains("was removed"), "{done}");
    assert_eq!(
        (&done["people"][1]["positions"], &done["people"][1]["error"]),
        (&json!(1), &json!(""))
    );
    assert_eq!(progress(&server, 1).await["position_ms"], MINUTE);
    let theirs = |row: &String| row.contains("/1/60000/") && !row.starts_with("2/");
    assert!(!dump(&server).iter().any(theirs), "somebody else got a position");
}

/// The other server belongs to whoever asks, so it may answer once their account is closed here.
#[tokio::test]
async fn an_administrator_who_lost_their_rights_meanwhile_makes_no_account() {
    for lost in [
        "update user set role = 'listener' where id = 1",
        "update user set disabled = 1 where id = 1",
        "delete from session where user_id = 1",
    ] {
        let server = start().await;
        let fake = Fake::start(Vec::new()).await;
        fake.add_person("zoe", "Zoé", json!([]), json!([]));
        let signs = Arc::new([const { Notify::const_new() }; 2]);
        let people = json!({ "users": fake.change(|shelf| shelf.people.clone()) });
        fake.trouble("/api/users", Trouble::Held(people, Arc::clone(&signs)));
        let new = json!({ "name": "Back", "password": "a good password", "role": "admin" });
        let form = fake.form(json!([{ "id": "zoe", "new": new }]));
        let change = async {
            signs[0].notified().await;
            run(&server, lost).await;
            signs[1].notify_one();
        };
        let ((status, answer), ()) = tokio::join!(start_import(&server, form), change);
        assert_eq!((status, answer), (StatusCode::FORBIDDEN, json!({ "error": "not allowed" })));
        assert_eq!(dump(&server).len(), 2, "{lost}: {:?}", dump(&server));
    }
}

/// It may make administrators, with passwords that whoever asks knows.
#[tokio::test]
async fn an_import_needs_a_recent_proof() {
    let server = start().await;
    let fake = Fake::start(Vec::new()).await;
    fake.add_person("zoe", "Zoé", json!([]), json!([]));
    let old = "update session set proved_at = 0";
    let recent = "update session set proved_at = unixepoch() * 1000 where user_id = 1";
    let refused = json!({ "error": "prove first that it is you", "reason": "proof" });
    let asked = || fake.change(|shelf| shelf.asked.len());

    // Before the body is read.
    run(&server, old).await;
    let read = Arc::new(Notify::new());
    let reading = Arc::clone(&read);
    let body = futures_util::stream::poll_fn(move |_| {
        reading.notify_one();
        std::task::Poll::<Option<Result<Bytes>>>::Pending
    });
    let request = Request::post(IMPORT)
        .header("host", "127.0.0.1")
        .header("authorization", format!("Bearer {}", server.admin))
        .header("content-type", "application/json")
        .body(Body::from_stream(body))
        .unwrap();
    let router = chapiton::http::router(server.app.clone(), Vec::new());
    let answer = tokio::time::timeout(Duration::from_secs(5), router.oneshot(request)).await;
    let answer = answer.expect("the body is read first").unwrap();
    assert_eq!(answer.status(), StatusCode::FORBIDDEN);
    assert!(read.notified().now_or_never().is_none());

    // It may end while the other server answers, even for an account that has no rights.
    let signs = Arc::new([const { Notify::const_new() }; 2]);
    let people = json!({ "users": fake.change(|shelf| shelf.people.clone()) });
    let new = json!({ "name": "Zoé", "password": "a good password", "role": "listener" });
    let form = fake.form(json!([{ "id": "zoe", "new": new }]));
    let before = asked();
    assert_eq!(start_import(&server, form.clone()).await, (StatusCode::FORBIDDEN, refused.clone()));
    assert_eq!(asked(), before, "the other server is not asked");
    run(&server, recent).await;
    fake.trouble("/api/users", Trouble::Held(people, Arc::clone(&signs)));
    let change = async {
        signs[0].notified().await;
        run(&server, old).await;
        signs[1].notify_one();
    };
    let (answer, ()) = tokio::join!(start_import(&server, form.clone()), change);
    assert_eq!(answer, (StatusCode::FORBIDDEN, refused));
    assert_eq!(dump(&server).len(), 2, "{:?}", dump(&server));
    let jobs = server
        .app
        .db
        .read(|c| Ok(c.query_row("select count(*) from job", [], |row| row.get::<_, i64>(0))?));
    assert_eq!(jobs.await.unwrap(), 0);

    // To look, it is not needed.
    signs[1].notify_one();
    let look = json!({ "address": fake.address, "token": TOKEN });
    let looked = server.call(&server.admin, Method::POST, LOOK, Some(look)).await;
    assert_eq!(looked.0, StatusCode::OK, "{}", looked.1);
    run(&server, recent).await;
    signs[1].notify_one();
    let mut form = form;
    form["people"][0]["new"]["role"] = json!("admin");
    assert_eq!(start_import(&server, form).await.0, StatusCode::CREATED);
    let role = "select role from user where name = 'Zoé'";
    let role = server.app.db.read(|c| Ok(c.query_row(role, [], |row| row.get::<_, String>(0))?));
    assert_eq!(role.await.unwrap(), "admin");
}

/// The import has already found which book is which.
#[tokio::test]
async fn a_book_removed_meanwhile_gives_nothing_to_the_next_one() {
    let server = start().await;
    let titles = ["Le phare", "La digue"];
    for (id, title) in (1..).zip(titles) {
        here(&server, id, title, title).await;
    }
    let books = [("a", titles[0]), ("b", titles[1])].map(|(id, title)| there(id, title, json!({})));
    let fake = Fake::start(books.to_vec()).await;
    let positions = json!([at("a", 60.0, day(1)), at("b", 60.0, day(1))]);
    fake.add_person("zoe", "Zoé", positions, json!([mark("a", 5, "ici"), mark("b", 5, "là")]));
    let signs = Arc::new([const { Notify::const_new() }; 2]);
    let zoe = fake.change(|shelf| shelf.people[0].clone());
    let form = fake.form(json!([{ "id": "zoe", "account": LISTENER }]));
    assert_eq!(start_import(&server, form).await.0, StatusCode::CREATED);
    fake.trouble("/api/users/zoe", Trouble::Held(zoe, Arc::clone(&signs)));

    let change = async {
        signs[0].notified().await;
        run(&server, "delete from item where id = 2").await;
        let new = "insert into item (library_id, folder_id, path, title, sort_title, added_at,
             duration_ms) values (1, 1, 'Le givre', 'Le givre', '', 0, 36000000)";
        run(&server, new).await;
        signs[1].notify_one();
    };
    let (outcome, ()) = tokio::join!(run_job(&server, Stop::default()), change);
    outcome.unwrap();
    let person = &last(&server).await["people"][0];
    assert_eq!((&person["positions"], &person["bookmarks"]), (&json!(1), &json!(1)), "{person}");
    let connection = Connection::open(server.dir.path().join("test.db")).unwrap();
    for table in ["progress", "listening", "bookmark"] {
        let sql = format!("select group_concat(item_id) from {table}");
        let items: String = connection.query_row(&sql, [], |row| row.get(0)).unwrap();
        assert_eq!(items, "1", "{table}");
    }
}

#[tokio::test]
async fn an_audiobookshelf_may_be_below_a_path() {
    let server = start().await;
    let fake = Fake::start(Vec::new()).await;
    let answer = json!({ "isInit": true, "users": [], "libraries": [] });
    for path in ["/books/status", "/books/api/users", "/books/api/libraries"] {
        fake.trouble(path, Trouble::Answer(answer.clone()));
    }
    for address in ["/books", "/books/", "/books/?x=1#y"] {
        let form = json!({ "address": format!("{}{address}", fake.address), "token": TOKEN });
        let (status, found) = server.call(&server.admin, Method::POST, LOOK, Some(form)).await;
        assert_eq!(status, StatusCode::OK, "{address} {found}");
    }
}

/// An administrator can run a failed job again, whatever came after it.
#[tokio::test]
async fn an_old_import_does_not_take_the_place_of_a_new_one() {
    let server = start().await;
    here(&server, 1, "Le phare", "Le phare").await;
    let fake = Fake::start(vec![there("a", "Le phare", json!({}))]).await;
    fake.add_person("zoe", "Zoé", json!([at("a", 60.0, day(1))]), json!([]));
    fake.trouble("/api/libraries", Trouble::Status(500));
    assert_eq!(import(&server, &fake).await["state"], "failed");
    fake.change(|shelf| shelf.troubles.clear());

    let form = fake.form(json!([{ "id": "zoe", "account": LISTENER }]));
    assert_eq!(start_import(&server, form).await.0, StatusCode::CREATED);
    let payload = json!([["zoe", ADMIN]]);
    let old = Task { id: 1, key: String::new(), payload, stop: Stop::default() };
    assert!((KIND.run)(server.app.clone(), old).await.is_err());
    assert_eq!(last(&server).await["state"], "queued");
    run_job(&server, Stop::default()).await.unwrap();
    let done = last(&server).await;
    assert_eq!((&done["state"], &done["people"][0]["positions"]), (&json!("done"), &json!(1)));
    assert_eq!(progress(&server, 1).await["position_ms"], MINUTE);
}

/// Asks until the answer is the expected one.
async fn until(server: &Server, uri: &str, expected: impl Fn(&Value) -> bool) -> Value {
    let wait = async {
        loop {
            let answer = server.call(&server.admin, Method::GET, uri, None).await.1;
            if expected(&answer) {
                return answer;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(5), wait).await.expect(uri)
}

/// The other tests do what the runner of the jobs does here.
#[tokio::test]
async fn an_import_goes_through_the_queue_of_the_server() {
    let server = start().await;
    here(&server, 1, "Le phare", "Le phare").await;
    let fake = Fake::start(vec![there("a", "Le phare", json!({}))]).await;
    fake.add_person("zoe", "Zoé", json!([at("a", 60.0, day(1))]), json!([mark("a", 5, "ici")]));
    let form = fake.form(json!([{ "id": "zoe", "account": LISTENER }]));
    let rules = Rules { grace: Duration::from_millis(30), ..Rules::default() };
    jobs::start_with(&server.app, rules);
    let running = |last: &Value| last["state"] == "running";

    // The other server never ends its answer, and somebody cancels the import.
    fake.trouble("/api/users/zoe", Trouble::Endless);
    assert_eq!(start_import(&server, form.clone()).await.0, StatusCode::CREATED);
    let first = until(&server, IMPORT, running).await;
    assert_eq!(start_import(&server, form.clone()).await.0, StatusCode::CONFLICT);
    let job = format!("/api/v1/jobs/{}", first["job"]);
    let status = server.call(&server.admin, Method::DELETE, &job, None).await.0;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let cancelled = last(&server).await;
    assert_eq!(cancelled["state"], "failed");
    assert!(cancelled["error"].as_str().unwrap().contains("start it again"), "{cancelled}");

    // The next one waits for the end of the first. The jobs then have to stop,
    // for a restore that fails: it starts again, but its token is gone.
    assert_eq!(start_import(&server, form.clone()).await.0, StatusCode::CREATED);
    until(&server, IMPORT, running).await;
    let halt = server.app.jobs.halt().await;
    assert!(halt.ended);
    drop(halt);
    let failed = |page: &Value| page["jobs"][0]["kind"] == KIND.name;
    until(&server, "/api/v1/jobs?state=failed", failed).await;
    let stopped = last(&server).await;
    assert_eq!(stopped["state"], "failed");
    assert!(stopped["error"].as_str().unwrap().contains("start it again"), "{stopped}");

    fake.change(|shelf| shelf.troubles.clear());
    assert_eq!(start_import(&server, form).await.0, StatusCode::CREATED);
    let done = until(&server, IMPORT, |last| last["state"] == "done").await;
    assert_eq!((&done["error"], &done["people"][0]["positions"]), (&json!(""), &json!(1)));
    assert_eq!(done["people"][0]["bookmarks"], 1);
    assert_eq!(progress(&server, 1).await["position_ms"], MINUTE);
    let ended = |page: &Value| page["jobs"][0]["id"] == done["job"];
    let page = until(&server, "/api/v1/jobs?state=done", ended).await;
    let job = &page["jobs"][0];
    assert_eq!((&job["attempts"], &job["progress"]), (&json!(1), &json!(1000)));
}

/// Thousands of books are looked up one after the other.
#[tokio::test]
async fn looking_a_book_up_uses_an_index() {
    let server = start().await;
    let connection = Connection::open(server.dir.path().join("test.db")).unwrap();
    for (sql, index) in [
        (matching::BY_ASIN, "item_by_asin (asin=?)"),
        (matching::BY_PATH, "item_by_path (folder_id=? AND path=?)"),
        (matching::BY_TITLE, "item_by_match (match_key=?)"),
    ] {
        let mut statement = connection.prepare(&format!("explain query plan {sql}")).unwrap();
        let steps = statement.query_map(["x"], |row| row.get::<_, String>(3)).unwrap();
        let plan = steps.map(|step| step.unwrap()).collect::<Vec<_>>().join("; ");
        assert!(plan.contains(index) && !plan.contains("SCAN item"), "{plan}");
    }
}
