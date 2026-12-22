//! The other programs are small servers of the test. Every secret here has the
//! word "hush" in it, so that one that comes out is found wherever it is.
#![allow(clippy::unwrap_used)]

mod common;

use std::{
    collections::HashMap,
    fs, io,
    net::SocketAddr,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    Router,
    body::{Body, Bytes},
    extract::Request,
    http::{HeaderMap, Method, StatusCode},
    response::{IntoResponse, Response},
};
use chapiton::{
    Error,
    jobs::{Stop, Task},
    services::{
        File, Fixed, Link, Problem, Program, Service, State, Torrent, audible, is_set, prowlarr,
        torbox,
    },
};
use common::Server;
use http_body_util::BodyExt;
use serde_json::{Value, json};

// ---------------------------------------------------------------- Tools

const SECRET: &str = "hush";
const V1: &str = "/api/v1";

/// What a program was asked.
#[derive(Debug, Clone)]
struct Seen {
    method: Method,
    path: String,
    query: Vec<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
}

impl Seen {
    fn header(&self, name: &str) -> &str {
        self.headers.get(name).map_or("", |value| value.to_str().unwrap())
    }

    fn query(&self, name: &str) -> &str {
        self.queries(name).first().copied().unwrap_or_default()
    }

    fn queries(&self, name: &str) -> Vec<&str> {
        let same = self.query.iter().filter(|(other, _)| other == name);
        same.map(|(_, value)| value.as_str()).collect()
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    fn form(&self) -> HashMap<String, String> {
        pairs(&self.text()).into_iter().collect()
    }

    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap()
    }
}

fn pairs(text: &str) -> Vec<(String, String)> {
    let url = reqwest::Url::parse(&format!("http://x/?{text}")).unwrap();
    url.query_pairs().into_owned().collect()
}

/// A program that the test plays.
struct Fake {
    address: String,
    seen: Arc<Mutex<Vec<Seen>>>,
}

impl Fake {
    async fn start(answer: impl Fn(&Seen) -> Response + Send + Sync + 'static) -> Self {
        let seen = Arc::<Mutex<Vec<Seen>>>::default();
        let (log, answer) = (Arc::clone(&seen), Arc::new(answer));
        let handler = move |request: Request| {
            let (log, answer) = (Arc::clone(&log), Arc::clone(&answer));
            async move {
                let (parts, body) = request.into_parts();
                let seen = Seen {
                    method: parts.method,
                    path: parts.uri.path().to_owned(),
                    query: pairs(parts.uri.query().unwrap_or_default()),
                    headers: parts.headers,
                    body: body.collect().await.unwrap().to_bytes(),
                };
                let response = answer(&seen);
                log.lock().unwrap().push(seen);
                if response.headers().contains_key(SILENCE) {
                    std::future::pending::<()>().await;
                }
                response
            }
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let router = Router::new().fallback(handler);
        tokio::spawn(async move { axum::serve(listener, router).await });
        Self { address, seen }
    }

    fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }

    fn socket(&self) -> SocketAddr {
        self.address.trim_start_matches("http://").parse().unwrap()
    }

    /// How many times it was asked this.
    fn count(&self, path: &str) -> usize {
        self.seen().iter().filter(|seen| seen.path == path).count()
    }
}

/// An address where nothing listens.
const NOBODY: &str = "http://127.0.0.1:1";

/// No program at all, and never the real ones.
fn nobody() -> Fixed {
    Fixed {
        audible: Some(NOBODY.to_owned()),
        torbox: NOBODY.to_owned(),
        strangers: Vec::new(),
        patience: Duration::from_secs(3),
    }
}

/// On an answer that never comes.
const SILENCE: &str = "x-silence";

fn silence() -> Response {
    [(SILENCE, "1")].into_response()
}

fn answer(value: Value) -> Response {
    axum::Json(value).into_response()
}

fn failure(status: u16, value: Value) -> Response {
    (StatusCode::from_u16(status).unwrap(), axum::Json(value)).into_response()
}

/// Everything that the whole test program writes in its log, at every level.
fn log() -> &'static Mutex<Vec<u8>> {
    static LOG: Mutex<Vec<u8>> = Mutex::new(Vec::new());
    static START: std::sync::Once = std::sync::Once::new();
    struct Writer;
    impl io::Write for Writer {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            LOG.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    START.call_once(|| {
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_ansi(false)
            .with_writer(|| Writer)
            .init();
    });
    &LOG
}

/// A server that waits a very short time, and what it must never say.
struct Tested {
    server: Server,
    said: Mutex<String>,
}

impl Tested {
    async fn start(audible: Option<&Fake>, torbox: Option<&Fake>) -> Self {
        let address = |fake: Option<&Fake>| fake.map_or(NOBODY, |fake| &fake.address).to_owned();
        let (audible, torbox) = (Some(address(audible)), address(torbox));
        Self::with(Fixed { audible, torbox, ..nobody() }).await
    }

    async fn with(fixed: Fixed) -> Self {
        log();
        let server = Server::start().await;
        server.app.outside.fix(fixed);
        Self { server, said: Mutex::default() }
    }

    async fn admin(&self, method: Method, path: &str, body: Value) -> (StatusCode, Value) {
        let body = (!body.is_null()).then_some(body);
        let uri = format!("{V1}{path}");
        let answer = self.server.call(&self.server.admin, method, &uri, body).await;
        self.said.lock().unwrap().push_str(&answer.1.to_string());
        answer
    }

    async fn set(&self, name: &str, body: Value) {
        let (status, body) = self.admin(Method::PUT, &format!("/services/{name}"), body).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }

    async fn test(&self, name: &str, body: Value) -> Value {
        let path = format!("/services/{name}/test");
        let (status, body) = self.admin(Method::POST, &path, body).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body
    }

    /// For the errors and the values that did not pass through an answer.
    fn note(&self, value: &impl std::fmt::Debug) {
        self.said.lock().unwrap().push_str(&format!("{value:?}"));
    }

    /// At the end of each test.
    fn no_secret_came_out(&self) {
        let said = self.said.lock().unwrap();
        assert!(!said.contains(SECRET), "{said}");
        let log = String::from_utf8_lossy(&log().lock().unwrap()).into_owned();
        assert!(log.len() > 1000, "the log is not read");
        let line = log.lines().find(|line| line.contains(SECRET));
        assert!(line.is_none(), "{line:?}");
    }
}

fn problem<T: std::fmt::Debug>(result: Result<T, Error>) -> Problem {
    match result {
        Err(Error::Outside(_, problem)) => problem,
        other => panic!("{other:?}"),
    }
}

// ------------------------------------------------------------- Settings

const KEY: &str = "hush0prowlarr0key";

#[tokio::test]
async fn a_secret_goes_in_and_never_comes_out() {
    let prowlarr = Fake::start(prowlarr_status).await;
    let other = Fake::start(prowlarr_status).await;
    let tested = Tested::start(None, None).await;
    tested.set("prowlarr", json!({ "address": prowlarr.address, "key": KEY })).await;
    let address = prowlarr.address.replace("http://", " ") + "/ ";
    let login = json!({ "address": address, "username": "reader", "password": "hush é&=\n" });
    tested.set("qbittorrent", login).await;
    tested.set("torbox", json!({ "key": "hush-torbox" })).await;

    let (_, all) = tested.admin(Method::GET, "/services", Value::Null).await;
    assert_eq!(
        all,
        json!([
            { "name": "audible", "set": true, "address": "", "username": "",
              "has_password": false, "has_key": false, "region": "us" },
            { "name": "prowlarr", "set": true, "address": prowlarr.address, "username": "",
              "has_password": false, "has_key": true, "region": "" },
            { "name": "qbittorrent", "set": true, "address": prowlarr.address,
              "username": "reader", "has_password": true, "has_key": false, "region": "" },
            { "name": "torbox", "set": true, "address": "", "username": "",
              "has_password": false, "has_key": true, "region": "" },
        ])
    );

    // The stored key serves for the same address, never for another one.
    assert_eq!(tested.test("prowlarr", json!({})).await["ok"], true);
    assert_eq!(prowlarr.seen()[0].header("x-api-key"), KEY);
    for body in
        [json!({ "address": other.address }), json!({ "address": other.address, "key": "" })]
    {
        for (method, path) in
            [(Method::PUT, "/services/prowlarr"), (Method::POST, "/services/prowlarr/test")]
        {
            let (status, _) = tested.admin(method, path, body.clone()).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
        }
        let (status, _) = tested.admin(Method::PUT, "/services/qbittorrent", body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
    assert!(other.seen().is_empty());

    // The same address again changes nothing, and a key replaces a password.
    tested.set("prowlarr", json!({ "address": format!("{}/", prowlarr.address) })).await;
    assert_eq!(tested.test("prowlarr", json!({})).await["ok"], true);
    tested.set("qbittorrent", json!({ "key": "hush-key" })).await;
    let (_, all) = tested.admin(Method::GET, "/services", Value::Null).await;
    assert_eq!((&all[2]["has_key"], &all[2]["has_password"]), (&json!(true), &json!(false)));

    let (status, _) = tested.admin(Method::DELETE, "/services/prowlarr", Value::Null).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = tested.admin(Method::POST, "/services/prowlarr/test", json!({})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "nothing is left");
    let (status, body) =
        tested.admin(Method::GET, "/services/prowlarr/indexers", Value::Null).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_eq!(
        body,
        json!({ "error": "Prowlarr: it is not set up", "service": "prowlarr", "problem": "not_set" })
    );
    tested.no_secret_came_out();
}

#[tokio::test]
async fn settings_that_make_no_sense_are_refused() {
    let tested = Tested::start(None, None).await;
    let long = "a".repeat(600);
    for (name, body) in [
        ("prowlarr", json!({ "key": KEY })),
        ("prowlarr", json!({ "address": "", "key": KEY })),
        ("prowlarr", json!({ "address": "ftp://nas", "key": KEY })),
        ("prowlarr", json!({ "address": "file:///etc/passwd", "key": KEY })),
        ("prowlarr", json!({ "address": "http://me:hush@nas:9696", "key": KEY })),
        ("prowlarr", json!({ "address": format!("http://{long}"), "key": KEY })),
        ("prowlarr", json!({ "address": "http://nas", "key": "hush\r\nx: y" })),
        ("prowlarr", json!({ "address": "http://nas", "key": "hush é" })),
        ("prowlarr", json!({ "address": "http://nas", "key": long })),
        ("prowlarr", json!({ "address": "http://nas" })),
        ("qbittorrent", json!({ "address": "http://nas", "username": long, "password": "hush" })),
        ("torbox", json!({})),
        ("audible", json!({ "region": "atlantis" })),
    ] {
        for (method, end) in [(Method::PUT, ""), (Method::POST, "/test")] {
            let path = format!("/services/{name}{end}");
            let (status, answer) = tested.admin(method, &path, body.clone()).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{path} {body}: {answer}");
        }
    }
    let (status, _) = tested.admin(Method::PUT, "/services/plex", json!({ "key": "x" })).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = tested.admin(Method::PUT, "/services/torbox", json!({ "kye": KEY })).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let huge = json!({ "key": "a".repeat(20_000) });
    let (status, _) = tested.admin(Method::PUT, "/services/torbox", huge).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);

    tested.set("audible", json!({ "region": "fr" })).await;
    tested.set("audible", json!({})).await;
    let (_, all) = tested.admin(Method::GET, "/services", Value::Null).await;
    assert_eq!(all[0]["region"], "fr", "what is left out does not change");
    tested.no_secret_came_out();
}

fn prowlarr_status(seen: &Seen) -> Response {
    match (seen.path.as_str(), seen.header("x-api-key")) {
        ("/api/v1/system/status", KEY) => {
            answer(json!({ "appName": "Prowlarr", "version": "1.28.2.4885" }))
        }
        (_, KEY) => failure(404, json!({})),
        _ => failure(401, json!({ "error": "hush, wrong" })),
    }
}

#[tokio::test]
async fn a_test_says_what_is_wrong() {
    // The answer of a program to everything, and what the test says.
    type Case = (&'static str, fn(&Seen) -> Response, Value);
    let html = |_: &Seen| "<!DOCTYPE html><title>hush</title>".into_response();
    let cases: [Case; 17] = [
        ("prowlarr", prowlarr_status, json!(null)),
        ("prowlarr", |_| failure(401, json!({})), json!("refused")),
        (
            "prowlarr",
            |_| answer(json!({ "appName": "Radarr", "version": "5.0" })),
            json!("other_program"),
        ),
        (
            "prowlarr",
            |_| answer(json!({ "appName": "Prowlarr", "version": "0.4.1" })),
            json!("too_old"),
        ),
        ("prowlarr", html, json!("other_program")),
        ("prowlarr", |_| failure(500, json!({ "message": "hush" })), json!("failed")),
        (
            "prowlarr",
            |_| (StatusCode::FOUND, [("location", "/login?hush")]).into_response(),
            json!("other_program"),
        ),
        ("prowlarr", |_| "a".repeat(5 << 20).into_response(), json!("failed")),
        ("qbittorrent", |_| failure(403, json!({})), json!("busy")),
        ("qbittorrent", |_| failure(401, json!({})), json!("refused")),
        ("qbittorrent", |_| "Fails.".into_response(), json!("refused")),
        ("qbittorrent", html, json!("other_program")),
        ("qbittorrent", |_| "Ok.".into_response(), json!("other_program")),
        ("qbittorrent", |seen| old_qbittorrent(seen), json!("too_old")),
        (
            "torbox",
            |_| answer(json!({ "success": true, "detail": "", "data": { "plan": 2 } })),
            json!(null),
        ),
        (
            "torbox",
            |_| failure(403, json!({ "success": false, "error": "BAD_TOKEN", "detail": "hush" })),
            json!("refused"),
        ),
        (
            "torbox",
            |_| answer(json!({ "success": true, "detail": "", "data": { "plan": 0 } })),
            json!("plan"),
        ),
    ];
    let program = Arc::new(Mutex::new(cases[0].1));
    let current = Arc::clone(&program);
    let fake = Fake::start(move |seen| current.lock().unwrap()(seen)).await;
    let tested = Tested::start(None, Some(&fake)).await;
    for (at, (name, answers, expected)) in cases.into_iter().enumerate() {
        *program.lock().unwrap() = answers;
        let body = match name {
            "torbox" => json!({ "key": KEY }),
            "prowlarr" => json!({ "address": fake.address, "key": KEY }),
            _ => json!({ "address": fake.address, "username": "me", "password": "hush" }),
        };
        let said = tested.test(name, body).await;
        let expected = (&expected, &json!(expected.is_null()));
        assert_eq!((&said["problem"], &said["ok"]), expected, "{at} {name}");
        assert_eq!(said["error"] == "", said["ok"] == true, "{said}");
    }
    let (_, all) = tested.admin(Method::GET, "/services", Value::Null).await;
    assert!(all.as_array().unwrap().iter().skip(1).all(|service| service["set"] == false));
    tested.no_secret_came_out();
}

#[tokio::test]
async fn a_program_that_says_nothing_is_not_waited_for() {
    let silent = Fake::start(|_| silence()).await;
    for address in [&silent.address, NOBODY] {
        let patience = Duration::from_millis(50);
        let (audible, torbox) = (Some(address.to_owned()), address.to_owned());
        let tested = Tested::with(Fixed { audible, torbox, patience, ..nobody() }).await;
        for (name, body) in [
            ("audible", json!({})),
            ("prowlarr", json!({ "address": address, "key": KEY })),
            ("qbittorrent", json!({ "address": address, "password": "hush" })),
            ("torbox", json!({ "key": KEY })),
        ] {
            assert_eq!(tested.test(name, body).await["problem"], "no_answer", "{name}");
        }
        tested.no_secret_came_out();
    }
}

fn old_qbittorrent(seen: &Seen) -> Response {
    match seen.path.as_str() {
        "/api/v2/auth/login" => ([("set-cookie", "SID=hush; path=/")], "Ok.").into_response(),
        _ => "2.2".into_response(),
    }
}

// ------------------------------------------------------------ Catalogue

fn product(asin: &str, title: &str, language: &str) -> Value {
    json!({
        "asin": asin, "title": title, "language": language, "runtime_length_min": 90,
        "content_delivery_type": "SinglePartBook", "release_date": "2023-04-05",
        "authors": [{ "asin": "B0AUTHOR00", "name": "Ada Fields" }], "narrators": null,
    })
}

fn catalogue(seen: &Seen) -> Response {
    let mut first = product("B0SALT0001", "The Salt Road", "english");
    first["subtitle"] = json!("Tides,  book 1");
    first["narrators"] = json!([{ "name": "Tom Reed" }, { "name": "" }]);
    first["series"] = json!([{ "asin": "B0SERIES00", "title": "Tides", "sequence": "1" }]);
    first["publisher_name"] = json!("Harbour");
    first["publisher_summary"] = json!("<p>A <b>calm</b> sea &amp; a boat.</p><p>Then not.</p>");
    first["product_images"] = json!({ "500": "https://img.example/1.jpg" });
    match (seen.path.as_str(), seen.query("keywords")) {
        ("/1.0/catalog/products", "nobody") => failure(500, json!({})),
        ("/1.0/catalog/products", _) => {
            let mut show = product("B0PODCAST0", "A Salt Podcast", "english");
            show["content_delivery_type"] = json!("PodcastParent");
            let mut bad = product("B0SALT0003", &"Sel ".repeat(2000), "french");
            bad["product_images"] = json!({ "500": "javascript:alert(1)" });
            bad["release_date"] = json!("soon");
            let french = product("B0SALT0002", "La Route du sel", "french");
            answer(json!({ "products": [first, show, french, bad, { "asin": "B0NOTHING0" },
                product("../../etc", "A bad number", "english")], "total_results": 120 }))
        }
        ("/1.0/catalog/products/B0SALT0001", _) => answer(json!({ "product": first })),
        ("/1.0/catalog/products/B0NOTHING0", _) => {
            answer(json!({ "product": { "asin": "B0NOTHING0" } }))
        }
        _ => failure(404, json!({})),
    }
}

async fn with_a_book(tested: &Tested, asin: &'static str) -> i64 {
    let sql = "insert into item (library_id, title, sort_title, asin, added_at)
               values (1, 'Salt', 'salt', ?1, 0) returning id";
    let write = tested.server.app.db.write(move |t| {
        t.execute("insert into library (id, name, created_at) values (1, 'Books', 0)", [])?;
        Ok(t.query_row(sql, [asin], |row| row.get(0))?)
    });
    write.await.unwrap()
}

#[tokio::test]
async fn a_person_finds_a_book_to_ask_for() {
    let audible = Fake::start(catalogue).await;
    let tested = Tested::start(Some(&audible), None).await;
    let id = with_a_book(&tested, "B0SALT0001").await;
    let search = format!("{V1}/catalog/search?q=salt%20road");
    let (status, page) = tested.server.get(&search).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(page["next"], 2);
    assert_eq!(
        page["items"][0],
        json!({
            "title": "The Salt Road", "subtitle": "Tides, book 1", "authors": ["Ada Fields"],
            "narrators": ["Tom Reed"], "series": [{ "name": "Tides", "number": "1" }],
            "description": "A calm sea & a boat.\nThen not.", "publisher": "Harbour",
            "year": 2023, "language": "en", "genres": [], "asin": "B0SALT0001", "isbn": null,
            "duration_ms": 5_400_000, "released": "2023-04-05",
            "cover_url": "https://img.example/1.jpg", "item": id,
        })
    );
    let asins: Vec<_> =
        page["items"].as_array().unwrap().iter().map(|book| &book["asin"]).collect();
    assert_eq!(asins, ["B0SALT0001", "B0SALT0002", "B0SALT0003"], "no podcast, no empty book");
    let bad = &page["items"][2];
    assert_eq!(bad["title"].as_str().unwrap().len(), 500);
    assert_eq!((&bad["cover_url"], &bad["released"]), (&json!(null), &json!(null)));
    assert_eq!((&page["items"][1]["item"], &bad["item"]), (&json!(null), &json!(null)));

    // The same question, in another way, is not asked again.
    let (_, french) = tested.server.get(&format!("{search}&language=fr")).await;
    assert_eq!(french["items"].as_array().unwrap().len(), 2);
    let (_, same) = tested.server.get(&format!("{V1}/catalog/search?q=+SALT++road&page=1")).await;
    assert_eq!(same, page);
    assert_eq!(audible.seen().len(), 1);
    let (_, last) = tested.server.get(&format!("{search}&page=3")).await;
    let pages: Vec<_> = audible.seen().iter().map(|seen| seen.query("page").to_owned()).collect();
    assert_eq!((&last["next"], &pages[..]), (&json!(null), &["0".into(), "2".into()][..]));

    let book = format!("{V1}/catalog/b0salt0001");
    let (status, alone) = tested.server.get(&book).await;
    assert_eq!((status, &alone), (StatusCode::OK, &page["items"][0]));
    let sql = "update item set missing_at = 1";
    tested.server.app.db.write(move |t| Ok(t.execute(sql, [])?)).await.unwrap();
    let (_, alone) = tested.server.get(&book).await;
    assert_eq!(alone["item"], json!(null), "the library is always read again");
    assert_eq!(audible.seen().len(), 3);

    for (uri, expected) in [
        ("/catalog/B0NOTHING0", StatusCode::NOT_FOUND),
        ("/catalog/B0UNKNOWN0", StatusCode::NOT_FOUND),
        ("/catalog/..%2F..%2Fx", StatusCode::NOT_FOUND),
        ("/catalog/search?q=", StatusCode::BAD_REQUEST),
        ("/catalog/search", StatusCode::BAD_REQUEST),
        ("/catalog/search?q=a&page=0", StatusCode::BAD_REQUEST),
        ("/catalog/search?q=a&page=11", StatusCode::BAD_REQUEST),
        (&format!("/catalog/search?q={}", "a".repeat(201)), StatusCode::BAD_REQUEST),
        ("/catalog/search?q=nobody", StatusCode::BAD_GATEWAY),
    ] {
        assert_eq!(tested.server.get(&format!("{V1}{uri}")).await.0, expected, "{uri}");
    }
    assert!(audible.seen().iter().all(|seen| !seen.path.contains("..")));
}

#[tokio::test]
async fn looking_in_the_library_reads_an_index() {
    let tested = Tested::start(None, None).await;
    let read = tested.server.app.db.read(|c| {
        let mut statement = c.prepare(&format!("explain query plan {}", audible::IN_LIBRARY))?;
        let (mut rows, mut plan) = (statement.raw_query(), Vec::new());
        while let Some(row) = rows.next()? {
            plan.push(row.get::<_, String>(3)?);
        }
        Ok(plan)
    });
    let plan = read.await.unwrap();
    assert!(plan[0].starts_with("SEARCH item USING INDEX item_by_asin (asin=?)"), "{plan:#?}");
}

// ------------------------------------------------------------- Prowlarr

const HASH: &str = "0123456789abcdef0123456789abcdef01234567";

fn release(title: &str) -> Value {
    json!({ "guid": format!("https://site.example/{title}?passkey=hush"), "title": title,
        "size": 5000, "age": 12, "seeders": 4, "protocol": "torrent", "indexerFlags": [] })
}

/// Five indexers: the answer of each one is chosen by its number.
fn indexers(seen: &Seen) -> Response {
    let indexer = |id: i64, privacy: &str| {
        json!({ "id": id, "name": format!("Site {id}"), "enable": id != 4, "protocol": "torrent",
            "privacy": privacy, "fields": [{ "name": "password", "value": "hush" }] })
    };
    let proxy = format!("http://{}", seen.header("host"));
    match (seen.path.as_str(), seen.query("indexerIds")) {
        ("/api/v1/indexer", _) => {
            let mut usenet = indexer(5, "private");
            usenet["protocol"] = json!("usenet");
            answer(json!([
                indexer(1, "public"),
                indexer(2, "semiPrivate"),
                indexer(3, "public"),
                indexer(4, "public"),
                usenet,
                indexer(6, "public")
            ]))
        }
        ("/api/v1/search", "1") => {
            let mut known = release("The Salt Road");
            known["infoHash"] = json!(HASH.to_uppercase());
            known["magnetUrl"] =
                json!(format!("{proxy}/1/download?apikey={KEY}&link=hush-a%2B&file=The+Salt"));
            let mut magnet = release(&"Salt\u{202e}\n ".repeat(1000));
            magnet["magnetUrl"] =
                json!(format!("magnet:?xt=urn:btih:{HASH}&tr=https://t.example/hush"));
            let mut usenet = release("Usenet");
            usenet["protocol"] = json!("usenet");
            answer(json!([known, magnet, usenet, release("No way to get it")]))
        }
        ("/api/v1/search", "2") => {
            let mut hidden = release("Private");
            hidden["downloadUrl"] =
                json!(format!("{proxy}/2/download?apikey={KEY}&link=hush-b&file=P"));
            hidden["indexerFlags"] = json!(["freeleech"]);
            hidden["seeders"] = json!(null);
            hidden["size"] = json!(-1);
            answer(json!([hidden]))
        }
        ("/api/v1/search", "3") => silence(),
        ("/api/v1/search", _) => failure(500, json!({ "message": "hush" })),
        _ => failure(404, json!({})),
    }
}

/// `site` plays the site of a stranger.
async fn with_prowlarr(fake: &Fake, site: Option<&Fake>) -> Tested {
    let strangers = site.map(Fake::socket).into_iter().collect();
    let tested = Tested::with(Fixed { strangers, ..nobody() }).await;
    tested.set("prowlarr", json!({ "address": fake.address, "key": KEY })).await;
    tested
}

#[tokio::test]
async fn a_slow_indexer_only_loses_its_own_releases() {
    let fake = Fake::start(indexers).await;
    let tested = with_prowlarr(&fake, None).await;
    let app = &tested.server.app;
    let search = prowlarr::search(app, " salt\n road ", Duration::from_millis(500));
    let mut found = search.await.unwrap();
    found.silent.sort();
    assert_eq!(found.silent, ["Site 3", "Site 6"]);
    found.releases.sort_by_key(|release| (release.indexer_id, release.title.len()));
    let [known, magnet, private] = &found.releases[..] else { panic!("{:?}", found.releases) };

    assert_eq!((known.key.as_str(), known.info_hash.as_deref()), (HASH, Some(HASH)));
    assert_eq!((known.size, known.age_days, known.seeders), (5000, 12, Some(4)));
    assert_eq!((known.private, known.freeleech, &*known.indexer), (false, false, "Site 1"));
    assert_eq!(magnet.info_hash.as_deref(), Some(HASH), "read in the magnet");
    assert!(magnet.title.chars().count() <= 500 && !magnet.title.contains('\n'));
    assert!(private.private && private.freeleech && private.info_hash.is_none());
    assert_eq!((private.seeders, private.size), (None, 0));
    // Always the same, and nothing of the address can be read in it.
    assert_eq!(private.key, "9e2fc70b8e8d3ab57debc5de9ddb668fed0efc33");

    let seen = fake.seen();
    let searches: Vec<_> = seen.iter().filter(|seen| seen.path == "/api/v1/search").collect();
    assert_eq!(searches.len(), 4, "neither the one that is off nor the usenet one");
    assert!(
        searches.iter().all(|seen| {
            seen.query("query") == "salt road" && seen.query("categories") == "3030"
        })
    );
    assert!(
        seen.iter().all(|seen| seen.header("x-api-key") == KEY && seen.query("apikey").is_empty())
    );

    let (_, list) = tested.admin(Method::GET, "/services/prowlarr/indexers", Value::Null).await;
    assert_eq!(list[1], json!({ "id": 2, "name": "Site 2", "private": true, "enabled": true }));
    assert_eq!(list.as_array().unwrap().len(), 5);
    // The link is stored later on. It must not take the key along.
    let links: Vec<_> = found.releases.iter().map(|release| json!(release.link)).collect();
    let expected = json!({ "prowlarr": { "indexer": 1, "link": "hush-a+", "file": "The Salt" } });
    assert_eq!(links[0], expected);
    assert!(!json!(links).to_string().contains(KEY));
    tested.note(&found);
    tested.note(&found.releases.iter().map(|release| json!(release)).collect::<Vec<_>>());
    tested.no_secret_came_out();
}

/// A torrent file with these fields in its "info".
fn torrent_file(info: &str) -> Vec<u8> {
    format!("d8:announce28:https://t.example/hush/a/b/c4:infod{info}ee").into_bytes()
}

const INFO: &str = "6:lengthi5e4:name4:book12:piece lengthi16384e6:pieces0:7:privatei1e";
/// Of the file above, computed by another program.
const INFO_HASH: &str = "35ca431aedadb2e0e53adaa1e8f25824e089f62c";

fn link(indexer: i64) -> Link {
    Link::Prowlarr { indexer, link: "hush+a/=&".to_owned(), file: "The Salt Road".to_owned() }
}

#[tokio::test]
async fn the_key_of_prowlarr_stays_with_prowlarr() {
    let site = Fake::start(|seen| match seen.path.as_str() {
        "/file" => torrent_file(INFO).into_response(),
        _ => (StatusCode::FOUND, [("location", format!("http://{}/again", seen.header("host")))])
            .into_response(),
    })
    .await;
    let elsewhere = site.address.clone();
    let fake = Fake::start(move |seen| {
        let to =
            |place: String| (StatusCode::MOVED_PERMANENTLY, [("location", place)]).into_response();
        match seen.path.as_str() {
            "/1/download" => torrent_file(INFO).into_response(),
            "/2/download" => to(format!("magnet:?xt=urn:btih:{HASH}&tr=https://t.example/hush")),
            "/3/download" => to(format!("{elsewhere}/file?hush")),
            "/4/download" => to(format!("{elsewhere}/again?hush")),
            "/5/download" => "<html>Sign in</html>".into_response(),
            "/6/download" => to("file:///etc/passwd".to_owned()),
            "/7/download" => failure(404, json!({})),
            "/8/download" => failure(500, json!({ "message": "hush" })),
            _ => vec![b'd'; 5 << 20].into_response(),
        }
    })
    .await;
    let tested = with_prowlarr(&fake, Some(&site)).await;
    let app = &tested.server.app;
    for (indexer, hash) in [(1, INFO_HASH), (2, HASH), (3, INFO_HASH)] {
        let torrent = prowlarr::torrent(app, &link(indexer)).await.unwrap();
        assert_eq!((torrent.hash(), torrent.private), (hash, indexer != 2));
        tested.note(&torrent);
    }
    assert_eq!(fake.seen()[0].query("link"), "hush+a/=&");
    assert_eq!(fake.seen()[0].header("x-api-key"), KEY);
    assert_eq!(site.seen()[0].header("x-api-key"), "");
    for (indexer, expected) in [
        (4, Problem::BadRelease),
        (5, Problem::BadRelease),
        (6, Problem::BadRelease),
        (7, Problem::BadRelease),
        (8, Problem::Failed),
        (9, Problem::Failed),
    ] {
        let result = prowlarr::torrent(app, &link(indexer)).await;
        tested.note(&result);
        assert_eq!(problem(result), expected, "{indexer}");
    }
    assert!(site.count("/again") <= 5, "it does not turn forever");
    let magnet = Link::Magnet("magnet:?hush".to_owned());
    assert_eq!(problem(prowlarr::torrent(app, &magnet).await), Problem::BadRelease);
    tested.no_secret_came_out();
}

/// Something of the user that answers to anybody of its network, and the many
/// ways to write its address.
async fn router() -> (Fake, Vec<String>) {
    let router = Fake::start(|_| torrent_file(INFO).into_response()).await;
    let port = router.socket().port();
    let hosts = [
        "127.0.0.1",
        "localhost",
        "2130706433",
        "0x7f.1",
        "127.0.0.1.",
        "[::ffff:127.0.0.1]",
        "[::ffff:7f00:1]",
        "0.0.0.0",
        "[::1]",
        "[::]",
        "me:hush@127.0.0.1",
    ];
    let places = hosts.map(|host| format!("http://{host}:{port}/file?hush")).to_vec();
    (router, places)
}

/// Whoever writes a release chooses where its link leads.
#[tokio::test]
async fn a_release_never_leads_into_the_private_network() {
    let (router, places) = router().await;
    let to = |place: &str| (StatusCode::FOUND, [("location", place.to_owned())]).into_response();
    // The site of a stranger, which is public, sends further.
    let first = places[0].clone();
    let site = Fake::start(move |_| to(&first)).await;
    let mut targets = places.clone();
    // The address of Prowlarr itself, where other programs may answer too.
    targets.extend([site.address.clone(), "/file".to_owned()]);
    let count = targets.len();
    let fake = Fake::start(move |seen| match seen.path.trim_matches('/').split_once('/') {
        Some((number, "download")) => to(&targets[number.parse::<usize>().unwrap()]),
        _ => torrent_file(INFO).into_response(),
    })
    .await;
    let tested = with_prowlarr(&fake, Some(&site)).await;
    let app = &tested.server.app;
    for number in 0..count {
        let result = prowlarr::torrent(app, &link(number as i64)).await;
        tested.note(&result);
        let text = result.as_ref().unwrap_err().to_string();
        assert_eq!(text, "Prowlarr: this release leads to an address that is not public");
        assert_eq!(problem(result), Problem::NotPublic, "{:?}", places.get(number));
        assert!(Problem::NotPublic.is_of_the_release());
    }
    assert_eq!((router.seen().len(), site.seen().len(), fake.count("/file")), (0, 1, 0));
    tested.no_secret_came_out();
}

#[tokio::test]
async fn a_link_of_torbox_never_leads_into_the_private_network() {
    let (router, places) = router().await;
    let first = places[0].clone();
    let site =
        Fake::start(move |_| (StatusCode::FOUND, [("location", first.clone())]).into_response())
            .await;
    let (tested, _fake, state) = with_files(vec![], Some(&site)).await;
    let (folder, task) = (folder(), task(&Stop::default()));
    let files = [File { id: 3, path: "1.mp3".to_owned(), size: 9 }];
    for place in places.into_iter().chain([site.address.clone()]) {
        state.lock().unwrap().site = place.clone();
        let result = torbox::fetch(&tested.server.app, "9", &files, folder.path(), &task).await;
        tested.note(&result);
        assert_eq!(problem(result), Problem::NotPublic, "{place}");
    }
    assert_eq!((router.seen().len(), site.seen().len()), (0, 1));
    state.lock().unwrap().site = "file:///etc/passwd".to_owned();
    let result = torbox::fetch(&tested.server.app, "9", &files, folder.path(), &task).await;
    assert_eq!(problem(result), Problem::BadRelease);
    tested.no_secret_came_out();
}

/// The next module stores the link of a release until it is used.
#[test]
fn a_link_can_be_stored() {
    let stored = serde_json::to_string(&link(3)).unwrap();
    let read: Link = serde_json::from_str(&stored).unwrap();
    assert_eq!(serde_json::to_string(&read).unwrap(), stored);
}

// ---------------------------------------------------------- qBittorrent

const PASSWORD: &str = "hush, correct é";
const DOWNLOAD: Program = Program::Qbittorrent;

#[derive(Default)]
struct Qbittorrent {
    /// Its torrents, whoever added them.
    rows: Vec<Value>,
    logins: usize,
    /// How many times it still ends the session of whoever comes.
    ends: usize,
    /// How many times it answers without the torrent it just received.
    late: usize,
    /// It does not understand the filters, and gives everything.
    simple: bool,
    files: Value,
}

type Shared<T> = Arc<Mutex<T>>;

fn row(hash: &str, category: &str) -> Value {
    json!({ "hash": hash, "category": category, "state": "downloading", "progress": 0.25,
        "size": 4000, "eta": 90, "save_path": "/downloads/books" })
}

fn hash(letter: char) -> String {
    letter.to_string().repeat(40)
}

fn qbittorrent(state: &Shared<Qbittorrent>, seen: &Seen) -> Response {
    let mut state = state.lock().unwrap();
    let path = seen.path.strip_prefix("/api/v2/").unwrap();
    if path == "auth/login" {
        state.logins += 1;
        if seen.form()["username"] != "reader" || seen.form()["password"] != PASSWORD {
            return "Fails.".into_response();
        }
        let cookie = format!("QBT_SID_80=hush-{}; HttpOnly; path=/", state.logins);
        return (StatusCode::NO_CONTENT, [("set-cookie", cookie)]).into_response();
    }
    if seen.header("cookie") != format!("QBT_SID_80=hush-{}", state.logins) || state.ends > 0 {
        state.ends = state.ends.saturating_sub(1);
        return failure(403, json!("Forbidden"));
    }
    match path {
        "app/webapiVersion" => "2.11.2".into_response(),
        "app/version" => "v5.0.1".into_response(),
        "torrents/info" => {
            let (hashes, all) = (seen.query("hashes"), state.simple);
            let rows = state.rows.iter();
            let rows = rows.filter(|row| all || hashes.contains(row["hash"].as_str().unwrap()));
            let mut rows: Vec<_> = rows.cloned().collect();
            if state.late > 0 && rows.pop().is_some() {
                state.late -= 1;
            }
            answer(json!(rows))
        }
        "torrents/files" => answer(state.files.clone()),
        "torrents/add" => {
            let body = seen.text();
            let hash = match body.split("urn:btih:").nth(1) {
                Some(magnet) => &magnet[..40],
                None => INFO_HASH,
            };
            if let Some(row) = state.rows.iter_mut().find(|row| row["hash"] == hash) {
                row["touched"] = json!(true);
                return "Fails.".into_response();
            }
            let category = if body.contains("name=\"category\"\r\n\r\nchapiton\r\n") {
                "chapiton"
            } else {
                ""
            };
            state.rows.push(row(hash, category));
            "Ok.".into_response()
        }
        "torrents/delete" => {
            let hashes = seen.form()["hashes"].clone();
            state
                .rows
                .retain(|row| hashes != "all" && !hashes.contains(row["hash"].as_str().unwrap()));
            "".into_response()
        }
        other => panic!("{other}"),
    }
}

async fn with_qbittorrent(rows: Vec<Value>) -> (Tested, Fake, Shared<Qbittorrent>) {
    let state = Arc::new(Mutex::new(Qbittorrent { rows, ..Default::default() }));
    let shared = Arc::clone(&state);
    let fake = Fake::start(move |seen| qbittorrent(&shared, seen)).await;
    let tested = Tested::start(None, None).await;
    let login = json!({ "address": fake.address, "username": "reader", "password": PASSWORD });
    tested.set("qbittorrent", login).await;
    (tested, fake, state)
}

fn magnet(hash: &str) -> Torrent {
    Torrent::from_magnet(&format!("magnet:?xt=urn:btih:{hash}&tr=https://t.example/hush")).unwrap()
}

#[tokio::test]
async fn nothing_outside_the_category_is_touched() {
    let theirs = [row(&hash('a'), ""), row(&hash('b'), "films"), row(&hash('c'), "Chapiton")];
    for simple in [false, true] {
        let rows = [&theirs[..], &[row(&hash('d'), "chapiton")]].concat();
        let (tested, fake, state) = with_qbittorrent(rows).await;
        state.lock().unwrap().simple = simple;
        state.lock().unwrap().files = json!([{ "name": "a", "size": 1 }]);
        let app = &tested.server.app;

        let mut ids: Vec<_> = ['a', 'b', 'c', 'd', 'e'].map(hash).to_vec();
        let bad = ["all", "", "a|b", "-", &format!("{}|{}", hash('d'), hash('a'))];
        ids.extend(bad.map(str::to_owned));
        let states = DOWNLOAD.states(app, &ids).await.unwrap();
        assert_eq!(
            states.iter().map(|download| &download.id).collect::<Vec<_>>(),
            ids.iter().collect::<Vec<_>>()
        );
        for download in &states {
            let expected = if download.id == hash('d') { State::Running } else { State::Gone };
            assert_eq!(download.state, expected, "{}", download.id);
        }
        for id in ids.iter().filter(|id| **id != hash('d')) {
            assert_eq!(problem(DOWNLOAD.files(app, id).await), Problem::Gone, "{id}");
            DOWNLOAD.remove(app, id, true).await.unwrap();
        }
        // Adding it again would give our trackers to the torrent of somebody.
        for letter in ['a', 'b', 'c'] {
            assert_eq!(problem(DOWNLOAD.add(app, &magnet(&hash(letter))).await), Problem::Taken);
        }
        assert_eq!(
            (fake.count("/api/v2/torrents/delete"), fake.count("/api/v2/torrents/add")),
            (0, 0)
        );

        DOWNLOAD.remove(app, &hash('d'), true).await.unwrap();
        DOWNLOAD.remove(app, &hash('d'), true).await.unwrap();
        let seen = fake.seen();
        let removals: Vec<_> = seen.iter().filter(|seen| seen.path.ends_with("/delete")).collect();
        assert_eq!(removals.len(), 1);
        assert_eq!(removals[0].method, Method::POST);
        assert_eq!(
            removals[0].form(),
            HashMap::from([
                ("hashes".to_owned(), hash('d')),
                ("deleteFiles".to_owned(), "true".to_owned()),
            ])
        );
        assert_eq!(state.lock().unwrap().rows, theirs, "as they were");
        assert!(
            seen.iter()
                .all(|seen| !seen.path.ends_with("/info") || !seen.query("hashes").is_empty())
        );
        tested.no_secret_came_out();
    }
}

#[tokio::test]
async fn the_same_torrent_is_downloaded_once() {
    let (tested, fake, state) = with_qbittorrent(vec![row(&hash('a'), "")]).await;
    let app = &tested.server.app;
    state.lock().unwrap().late = 3;
    let id = DOWNLOAD.add(app, &magnet(HASH)).await.unwrap();
    assert_eq!(id, HASH);
    assert_eq!(DOWNLOAD.add(app, &magnet(HASH)).await.unwrap(), id);
    assert_eq!(fake.count("/api/v2/torrents/add"), 1);

    let file = Torrent::from_file(torrent_file(INFO)).unwrap();
    let (first, second) = tokio::join!(DOWNLOAD.add(app, &file), DOWNLOAD.add(app, &file));
    assert_eq!((first.unwrap(), second.unwrap()), (INFO_HASH.to_owned(), INFO_HASH.to_owned()));
    let seen = fake.seen();
    let sent = seen.iter().filter(|seen| seen.path.ends_with("/add")).nth(1).unwrap().text();
    assert!(sent.contains(&String::from_utf8(torrent_file(INFO)).unwrap()), "{sent}");
    assert!(sent.contains("name=\"torrents\"; filename=\"release.torrent\""), "{sent}");
    assert_eq!(state.lock().unwrap().rows.len(), 3);
    assert_eq!(fake.count("/api/v2/auth/login"), 1);

    let states = DOWNLOAD.states(app, &[INFO_HASH.to_owned()]).await.unwrap();
    assert_eq!(
        json!(states[0]),
        json!({ "id": INFO_HASH, "state": "running", "progress": 250,
        "size": 4000, "remaining_ms": 90_000, "folder": "/downloads/books" })
    );

    // A torrent with two numbers is known by either.
    let second = "b".repeat(64);
    let both = format!("magnet:?xt=urn:btih:{}&xt=urn:btmh:1220{second}", hash('e'));
    state.lock().unwrap().rows.push(row(&hash('b'), "chapiton"));
    let id = DOWNLOAD.add(app, &Torrent::from_magnet(&both).unwrap()).await.unwrap();
    assert_eq!(DOWNLOAD.states(app, &[id]).await.unwrap()[0].state, State::Running);
    tested.no_secret_came_out();
}

#[tokio::test]
async fn a_wrong_password_is_tried_once() {
    let (tested, fake, state) = with_qbittorrent(vec![row(HASH, "chapiton")]).await;
    let app = &tested.server.app;
    let ids = [HASH.to_owned()];
    let state_of = async || DOWNLOAD.states(app, &ids).await.map(|states| states[0].state);
    // Several at once sign in once, and a session that ends starts again.
    let (first, second) = tokio::join!(state_of(), state_of());
    assert_eq!((first.unwrap(), second.unwrap()), (State::Running, State::Running));
    assert_eq!(state.lock().unwrap().logins, 1);
    state.lock().unwrap().ends = 1;
    assert_eq!(state_of().await.unwrap(), State::Running);
    assert_eq!(state.lock().unwrap().logins, 2);
    // It refuses for another reason: signing in again and again does not help.
    state.lock().unwrap().ends = 2;
    assert_eq!(problem(state_of().await), Problem::Refused);
    assert_eq!(state.lock().unwrap().logins, 3);

    // After five wrong passwords it would ban the whole server.
    let wrong = json!({ "username": "reader", "password": "hush, wrong" });
    tested.set("qbittorrent", wrong.clone()).await;
    for _ in 0..10 {
        assert_eq!(problem(state_of().await), Problem::Refused);
        assert_eq!(problem(DOWNLOAD.add(app, &magnet(HASH)).await), Problem::Refused);
    }
    assert_eq!(state.lock().unwrap().logins, 4);
    assert_eq!(tested.test("qbittorrent", json!({})).await["problem"], "refused");
    assert_eq!(state.lock().unwrap().logins, 5, "an administrator may try again");
    // The one that works is not the one that is stored.
    let right = tested.test("qbittorrent", json!({ "password": PASSWORD })).await;
    assert_eq!((&right["ok"], &right["version"]), (&json!(true), &json!("v5.0.1")));
    tested.set("qbittorrent", json!({ "password": PASSWORD })).await;
    assert_eq!(state_of().await.unwrap(), State::Running);
    assert!(fake.seen().iter().all(|seen| !seen.path.contains(SECRET)
        && seen.query.iter().all(|(_, value)| !value.contains(SECRET))));

    // With a key there is no session at all.
    let keys = Fake::start(|seen| match seen.header("authorization") {
        "Bearer hush-key" => answer(json!([row(HASH, "chapiton")])),
        _ => failure(401, json!({})),
    })
    .await;
    tested.set("qbittorrent", json!({ "address": keys.address, "key": "hush-key" })).await;
    assert_eq!(state_of().await.unwrap(), State::Running);
    tested.set("qbittorrent", json!({ "key": "hush-other" })).await;
    assert_eq!(problem(state_of().await), Problem::Refused);
    assert_eq!(keys.seen().len(), 2);
    tested.no_secret_came_out();
}

#[tokio::test]
async fn a_name_that_leaves_the_folder_is_refused() {
    let (tested, _fake, state) = with_qbittorrent(vec![row(HASH, "chapiton")]).await;
    let app = &tested.server.app;
    let files = async |files: Value| {
        state.lock().unwrap().files = files;
        DOWNLOAD.files(app, HASH).await
    };
    let good = json!([
        { "index": 0, "name": "Salt/01.mp3", "size": 10, "priority": 1 },
        { "index": 1, "name": "Salt/advert.txt", "size": 10, "priority": 0 },
        { "index": 2, "name": "Salt/CD 2/01.mp3", "size": 20, "priority": 7 },
    ]);
    let file = |id, path: &str, size| File { id, path: path.to_owned(), size };
    let expected = [file(0, "Salt/01.mp3", 10), file(2, "Salt/CD 2/01.mp3", 20)];
    assert_eq!(files(good).await.unwrap(), expected);
    let escapes = [
        "../../etc/passwd",
        "/etc/passwd",
        "Salt/../../x",
        "..\\x",
        "C:\\x",
        "Salt//x",
        "",
        "a\u{0}b",
    ];
    for name in escapes {
        let one = json!([{ "name": "Salt/01.mp3", "size": 1 }, { "name": name, "size": 1 }]);
        assert_eq!(problem(files(one).await), Problem::BadRelease, "{name:?}");
    }
    let twice = json!([{ "name": "Salt/1", "size": 1 }, { "name": "salt/1", "size": 1 }]);
    assert_eq!(problem(files(twice).await), Problem::BadRelease);
    let many: Vec<_> = (0..5001).map(|at| json!({ "name": at.to_string(), "size": 1 })).collect();
    assert_eq!(problem(files(json!(many)).await), Problem::BadRelease);
}

// --------------------------------------------------------------- TorBox

const BOX: Program = Program::Torbox;
const TORBOX_KEY: &str = "hush-torbox-key";

#[derive(Default)]
struct Torbox {
    items: Vec<Value>,
    /// The only answer of a creation, if there is one.
    creation: Option<(u16, Value)>,
    links: usize,
    /// Where the files are.
    site: String,
}

fn item(id: i64, day: u32, tags: Value) -> Value {
    json!({ "id": id, "download_type": "torrent", "hash": hash('a'), "tags": tags,
        "created_at": format!("2026-01-{day:02}T00:00:00Z"), "download_state": "downloading",
        "progress": 0.5, "size": 700, "eta": 30.0, "cached": false })
}

fn said(data: Value) -> Response {
    answer(json!({ "success": true, "error": null, "detail": "hush", "data": data }))
}

fn refused(status: u16, code: &str) -> Response {
    let same = json!({ "success": false, "error": code, "detail": "hush", "data": null });
    failure(status, same)
}

fn torbox_program(state: &Shared<Torbox>, seen: &Seen) -> Response {
    let mut state = state.lock().unwrap();
    let path = seen.path.strip_prefix("/v1/api/").unwrap();
    let is_link = path == "torrents/requestdl";
    let key = if is_link { seen.query("token") } else { seen.header("authorization") };
    if key.trim_start_matches("Bearer ") != TORBOX_KEY {
        return refused(401, "BAD_TOKEN");
    }
    let find = |state: &Torbox, id: i64| state.items.iter().position(|item| item["id"] == id);
    match path {
        "downloads/mylist" => {
            assert_eq!(seen.query("type"), "torrent");
            let ids = seen.queries("torrent_id");
            let mut items = state.items.clone();
            items.retain(|item| ids.is_empty() || ids.contains(&&*item["id"].to_string()));
            let age = |item: &Value| (item["created_at"].to_string(), item["id"].as_i64());
            items.sort_by_key(|item| std::cmp::Reverse(age(item)));
            items.truncate(seen.query("limit").parse().unwrap());
            if items.is_empty() { refused(404, "ITEM_NOT_FOUND") } else { said(json!(items)) }
        }
        "torrents/myitem" => match find(&state, seen.query("id").parse().unwrap()) {
            Some(at) => said(state.items[at].clone()),
            None => refused(404, "ITEM_NOT_FOUND"),
        },
        "torrents/createtorrent" => {
            if let Some((status, data)) = &state.creation {
                return failure(*status, data.clone());
            }
            // The same torrent gives the same item.
            if state.items.iter().all(|item| item["id"] != 50) {
                state.items.push(item(50, 20, json!(null)));
            }
            said(json!({ "torrent_id": 50, "hash": hash('a') }))
        }
        "torrents/edittorrent" => {
            let at = find(&state, seen.json()["torrent_id"].as_i64().unwrap()).unwrap();
            state.items[at]["tags"] = seen.json()["tags"].clone();
            said(json!(null))
        }
        "torrents/controltorrent" => {
            assert_eq!(seen.json()["operation"], "delete");
            let at = find(&state, seen.json()["torrent_id"].as_i64().unwrap()).unwrap();
            state.items.remove(at);
            said(json!(null))
        }
        "queued/controlqueued" => said(json!(null)),
        "torrents/checkcached" => {
            let asked = seen.json()["hashes"].as_array().unwrap().len();
            assert!(asked <= 100, "{asked}");
            said(
                json!({ hash('a').to_uppercase(): { "name": "x" }, hash('b'): null, hash('f'): { "name": "x" } }),
            )
        }
        "torrents/requestdl" => {
            state.links += 1;
            said(json!(format!("{}/{}?hush={}", state.site, seen.query("file_id"), state.links)))
        }
        other => panic!("{other}"),
    }
}

async fn with_torbox(items: Vec<Value>) -> (Tested, Fake, Shared<Torbox>) {
    with_files(items, None).await
}

/// `site` plays the one where TorBox puts the files.
async fn with_files(items: Vec<Value>, site: Option<&Fake>) -> (Tested, Fake, Shared<Torbox>) {
    let address = site.map(|site| site.address.clone()).unwrap_or_default();
    let state = Torbox { items, site: address, ..Default::default() };
    let state = Arc::new(Mutex::new(state));
    let shared = Arc::clone(&state);
    let fake = Fake::start(move |seen| torbox_program(&shared, seen)).await;
    let strangers = site.map(Fake::socket).into_iter().collect();
    let torbox = fake.address.clone();
    let tested = Tested::with(Fixed { torbox, strangers, ..nobody() }).await;
    tested.set("torbox", json!({ "key": TORBOX_KEY })).await;
    (tested, fake, state)
}

#[tokio::test]
async fn what_a_person_added_to_torbox_stays_theirs() {
    // The first one is of the same second as the one that we add.
    let theirs = vec![item(7, 20, json!(["films"])), item(8, 25, json!(null))];
    let (tested, fake, state) = with_torbox(theirs.clone()).await;
    let app = &tested.server.app;
    // The torrent is one that the account has: it is used and never changed.
    state.lock().unwrap().items.push(item(50, 20, json!(["mine"])));
    assert_eq!(BOX.add(app, &magnet(HASH)).await.unwrap(), "50");
    assert_eq!(BOX.states(app, &["50".to_owned()]).await.unwrap()[0].state, State::Running);
    // Even if nothing was added since.
    state.lock().unwrap().items.retain(|item| item["id"] != 8);
    assert_eq!(BOX.add(app, &magnet(HASH)).await.unwrap(), "50");
    for id in ["50", "7", "8", "9", "0", "-1", "all", ""] {
        BOX.remove(app, id, true).await.unwrap();
    }
    assert_eq!(fake.count("/v1/api/torrents/edittorrent"), 0);
    assert_eq!(fake.count("/v1/api/torrents/controltorrent"), 0);

    // A new one is ours.
    state.lock().unwrap().items = theirs.clone();
    state.lock().unwrap().items.pop();
    let file = Torrent::from_file(torrent_file(INFO)).unwrap();
    assert_eq!(BOX.add(app, &file).await.unwrap(), "50");
    assert_eq!(BOX.add(app, &file).await.unwrap(), "50");
    assert_eq!(state.lock().unwrap().items[1]["tags"], json!(["chapiton"]));
    assert_eq!(fake.count("/v1/api/torrents/edittorrent"), 1);
    let seen = fake.seen();
    let sent = seen.iter().rfind(|seen| seen.path.ends_with("/createtorrent")).unwrap().text();
    assert!(sent.contains(&String::from_utf8(torrent_file(INFO)).unwrap()), "{sent}");
    let left = fs::read_dir(tested.server.dir.path()).unwrap();
    let left = left.filter(|file| file.as_ref().unwrap().path().extension().unwrap() == "torrent");
    assert_eq!(left.count(), 0, "the torrent file does not stay on the disk");

    BOX.remove(app, "50", false).await.unwrap();
    assert_eq!(state.lock().unwrap().items, theirs[..1]);
    tested.no_secret_came_out();
}

#[tokio::test]
async fn torbox_may_have_no_place_left() {
    let (tested, fake, state) = with_torbox(vec![]).await;
    let app = &tested.server.app;
    let queued = json!({ "success": true, "detail": "", "data": { "queued_id": 5, "hash": HASH } });
    let refusal = |code: &str| json!({ "success": false, "error": code, "detail": "hush" });
    for (status, body, expected) in [
        (200, queued, Problem::Busy),
        (429, refusal("ACTIVE_LIMIT"), Problem::Busy),
        (429, json!("not even json"), Problem::Busy),
        (400, refusal("DIFF_ISSUE"), Problem::Busy),
        (400, refusal("BOZO_TORRENT"), Problem::BadRelease),
        (403, refusal("ITEM_NOT_ALLOWED"), Problem::BadRelease),
        (403, refusal("PLAN_RESTRICTED_FEATURE"), Problem::Plan),
        (500, refusal("DATABASE_ERROR"), Problem::Failed),
        (200, refusal("AUTH_ERROR"), Problem::Refused),
    ] {
        state.lock().unwrap().creation = Some((status, body));
        let result = BOX.add(app, &magnet(HASH)).await;
        tested.note(&result);
        assert_eq!(problem(result), expected);
        assert_eq!(expected.is_of_the_release(), expected == Problem::BadRelease);
    }
    let seen = fake.seen();
    let removals: Vec<_> =
        seen.iter().filter(|seen| seen.path.ends_with("/controlqueued")).collect();
    assert_eq!(removals.len(), 1);
    assert_eq!(removals[0].json(), json!({ "operation": "delete", "queued_id": 5 }));
    tested.no_secret_came_out();
}

#[tokio::test]
async fn torbox_says_where_the_downloads_are() {
    let with = |id: i64, changes: Value| {
        let mut item = item(id, 1, json!(["chapiton"]));
        item.as_object_mut().unwrap().extend(changes.as_object().unwrap().clone());
        item
    };
    let whole = json!({ "progress": 1.0, "download_present": true, "download_finished": true,
        "download_state": "completed", "files": [{ "id": 3, "name": "Salt/1.mp3", "size": 4 }] });
    let (tested, fake, state) = with_torbox(vec![
        with(1, json!({})),
        with(2, json!({ "download_state": "stalled (no seeds)" })),
        with(3, json!({ "download_state": "failed (Missing files)" })),
        with(
            4,
            json!({ "download_state": "completed", "progress": 1.0, "download_finished": true }),
        ),
        with(5, whole),
        with(6, json!({ "download_state": "queuedDL", "eta": 8_640_000.0, "progress": 0.0 })),
    ])
    .await;
    let app = &tested.server.app;
    let ids = ["1", "2", "3", "4", "5", "6", "7", "x"].map(str::to_owned);
    let states = BOX.states(app, &ids).await.unwrap();
    let expected = [
        State::Running,
        State::Stuck,
        State::Failed,
        State::Running,
        State::Done,
        State::Waiting,
        State::Gone,
        State::Gone,
    ];
    assert_eq!(states.iter().map(|download| download.state).collect::<Vec<_>>(), expected);
    assert_eq!(
        json!(states[0]),
        json!({ "id": "1", "state": "running", "progress": 500, "size": 700,
        "remaining_ms": 30_000, "folder": "" })
    );
    assert_eq!(fake.count("/v1/api/downloads/mylist"), 1, "one call for all of them");
    assert_eq!(BOX.states(app, &[]).await.unwrap(), []);

    assert_eq!(BOX.files(app, "5").await.unwrap()[0].path, "Salt/1.mp3");
    assert_eq!(BOX.files(app, "4").await.unwrap(), [], "not there yet");
    assert_eq!(problem(BOX.files(app, "7").await), Problem::Gone);
    for (name, infected) in [("../1.mp3", false), ("/1.mp3", false), ("Salt/1.mp3", true)] {
        state.lock().unwrap().items[4]["files"][0] =
            json!({ "id": 3, "name": name, "size": 4, "infected": infected });
        assert_eq!(problem(BOX.files(app, "5").await), Problem::BadRelease, "{name}");
    }

    let hashes: Vec<_> = (0..150).map(|at| format!("{at:040x}")).collect();
    let hashes = [hashes, vec![hash('a'), hash('b'), "bad".to_owned()]].concat();
    let ready = torbox::ready(app, &hashes).await.unwrap();
    assert_eq!(
        ready.into_iter().collect::<Vec<_>>(),
        [hash('a')],
        "and nothing that was not asked"
    );
    assert_eq!(fake.count("/v1/api/torrents/checkcached"), 2);
    tested.no_secret_came_out();
}

// ---------------------------------------------------- Files of TorBox

fn book() -> Vec<u8> {
    (0..700_000_u32).map(|at| (at / 7 % 251) as u8).collect()
}

fn task(stop: &Stop) -> Task {
    Task { id: 1, key: String::new(), payload: Value::Null, stop: stop.clone() }
}

/// The first byte that was asked for.
fn start(seen: &Seen) -> usize {
    let range = seen.header("range").trim_start_matches("bytes=").trim_end_matches('-');
    range.parse().unwrap_or(0)
}

/// As a good server answers.
fn give(seen: &Seen, content: &[u8]) -> Response {
    let start = start(seen);
    if start == 0 {
        return content.to_vec().into_response();
    }
    let range = format!("bytes {start}-{}/{}", content.len() - 1, content.len());
    let headers = [("content-range", range)];
    (StatusCode::PARTIAL_CONTENT, headers, content[start..].to_vec()).into_response()
}

/// These bytes, then nothing: the connection ends, or stays open for ever.
fn broken(content: &[u8], announced: Option<usize>, hangs: bool) -> Response {
    use futures_util::{StreamExt, stream};
    let pieces = content.chunks(50_000).map(|piece| Ok(Bytes::copy_from_slice(piece)));
    let pieces = stream::iter(pieces.collect::<Vec<_>>());
    let body = if hangs {
        Body::from_stream(pieces.chain(stream::pending()))
    } else {
        // What came before the cut is sent while this one waits.
        let cut = async {
            tokio::task::yield_now().await;
            Err(io::Error::other("cut"))
        };
        Body::from_stream(pieces.chain(stream::once(cut)))
    };
    let mut response = body.into_response();
    if let Some(length) = announced {
        response.headers_mut().insert("content-length", length.into());
    }
    response
}

fn without_length(content: Vec<u8>) -> Response {
    Body::from_stream(futures_util::stream::iter([Ok::<_, io::Error>(content)])).into_response()
}

type Site = fn(usize, &Seen) -> Response;

/// A download of one file of 700 000 bytes, and the site that gives it.
struct Fetching {
    tested: Tested,
    torbox: Shared<Torbox>,
    site: Fake,
    /// What the site answers to its first, second... question.
    answers: Shared<(usize, Site)>,
}

impl Fetching {
    async fn start() -> Self {
        let answers = Arc::new(Mutex::new((0, (|_, _| silence()) as Site)));
        let current = Arc::clone(&answers);
        let site = Fake::start(move |seen| {
            let mut current = current.lock().unwrap();
            current.0 += 1;
            current.1(current.0, seen)
        })
        .await;
        let (tested, _, torbox) = with_files(vec![], Some(&site)).await;
        Self { tested, torbox, site, answers }
    }

    /// Gives the result, what the site was asked, and how many links were made.
    async fn fetch(&self, folder: &Path, site: Site) -> (Result<(), Error>, Vec<Seen>, usize) {
        *self.answers.lock().unwrap() = (0, site);
        self.site.seen.lock().unwrap().clear();
        self.torbox.lock().unwrap().links = 0;
        let files = [File { id: 3, path: "Salt/CD 1/01.mp3".to_owned(), size: 700_000 }];
        let task = task(&Stop::default());
        let result = torbox::fetch(&self.tested.server.app, "9", &files, folder, &task).await;
        self.tested.note(&result);
        // The key opens the whole account: the site of the files does not need it.
        for seen in self.site.seen() {
            assert_eq!(seen.header("authorization"), "");
            assert!(!seen.query.iter().any(|(_, value)| value.contains(TORBOX_KEY)));
        }
        let links = self.torbox.lock().unwrap().links;
        (result, self.site.seen(), links)
    }
}

fn folder() -> tempfile::TempDir {
    tempfile::TempDir::new().unwrap()
}

/// All the files below a folder.
fn names(folder: &Path) -> Vec<String> {
    let mut names = Vec::new();
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            names.extend(self::names(&path))
        } else {
            names.push(path.to_str().unwrap().to_owned())
        }
    }
    names
}

fn check_book(folder: &Path) {
    assert!(fs::read(folder.join("Salt/CD 1/01.mp3")).unwrap() == book());
    assert_eq!(names(folder).len(), 1, "{:?}", names(folder));
}

#[tokio::test]
async fn a_cut_file_goes_on_where_it_stopped() {
    let (fetching, folder) = (Fetching::start().await, folder());
    let (result, seen, links) = fetching
        .fetch(folder.path(), |asked, seen| match asked {
            1 => broken(&book()[..300_000], Some(700_000), false),
            // The link is over.
            2 => failure(403, json!({})),
            _ => give(seen, &book()),
        })
        .await;
    result.unwrap();
    assert!(start(&seen[1]) > 0 && start(&seen[1]) <= 300_000);
    assert_eq!((start(&seen[2]), seen.len(), links), (start(&seen[1]), 3, 2));
    assert_eq!((seen[1].query("hush"), seen[2].query("hush")), ("1", "2"));
    check_book(folder.path());
    // A second call has nothing left to do.
    let (result, seen, links) = fetching.fetch(folder.path(), |_, _| failure(500, json!({}))).await;
    result.unwrap();
    assert_eq!((seen.len(), links), (0, 0));
    // What is longer than the file is not the start of it.
    let folder = self::folder();
    fs::write(folder.path().join(".chapiton-3"), vec![1; 700_001]).unwrap();
    let (result, _, _) = fetching.fetch(folder.path(), |_, seen| give(seen, &book())).await;
    result.unwrap();
    check_book(folder.path());
    fetching.tested.no_secret_came_out();
}

#[tokio::test]
async fn only_the_announced_file_is_kept() {
    let fetching = Fetching::start().await;
    let good: [Site; 5] = [
        // An error that says that all is well, and not how long it is.
        |asked, seen| match asked {
            1 => without_length("<html>Too many downloads</html>".into()),
            _ => give(seen, &book()),
        },
        // It does not know ranges, nor how long the file is.
        |asked, _| match asked {
            1 => broken(&book()[..300_000], Some(700_000), false),
            _ => without_length(book()),
        },
        // It gives another part than the one that was asked.
        |asked, seen| match asked {
            1 => broken(&book()[..300_000], Some(700_000), false),
            2 => {
                let headers = [("content-range", "bytes 100000-699999/700000")];
                let body = book()[..700_000 - start(seen)].to_vec();
                (StatusCode::PARTIAL_CONTENT, headers, body).into_response()
            }
            _ => give(seen, &book()),
        },
        // An error that says that all is well.
        |asked, seen| match asked {
            1 => "<html>Too many downloads</html>".into_response(),
            _ => give(seen, &book()),
        },
        |asked, seen| match asked {
            1 => (StatusCode::FOUND, [("location", "/moved?hush")]).into_response(),
            2 => (StatusCode::RANGE_NOT_SATISFIABLE, "").into_response(),
            _ => give(seen, &book()),
        },
    ];
    for (at, site) in good.into_iter().enumerate() {
        let folder = folder();
        let (result, _, _) = fetching.fetch(folder.path(), site).await;
        assert!(result.is_ok(), "{at}: {result:?}");
        check_book(folder.path());
    }

    let bad: [(Site, Problem); 4] = [
        // Longer than announced, whether it says so or not.
        (|_, _| [book(), vec![0; 10]].concat().into_response(), Problem::NoAnswer),
        (|_, _| broken(&[book(), book()].concat(), None, false), Problem::Failed),
        (|_, _| broken(&[], Some(700_000), false), Problem::NoAnswer),
        (
            |_, _| (StatusCode::FOUND, [("location", "/moved?hush")]).into_response(),
            Problem::NoAnswer,
        ),
    ];
    for (at, (site, expected)) in bad.into_iter().enumerate() {
        let folder = folder();
        let (result, seen, _) = fetching.fetch(folder.path(), site).await;
        assert_eq!(problem(result), expected, "{at}");
        assert!(seen.len() <= 18, "it gives up: {}", seen.len());
        let left = names(folder.path());
        assert!(left.iter().all(|name| name.ends_with("/.chapiton-3")), "{left:?}");
        assert!(left.iter().all(|name| fs::metadata(name).unwrap().len() == 0), "{at}");
    }
    fetching.tested.no_secret_came_out();
}

#[tokio::test]
async fn a_file_stops_with_its_job() {
    let site = Fake::start(|seen| match start(seen) {
        0 => broken(&book()[..300_000], Some(700_000), true),
        _ => give(seen, &book()),
    })
    .await;
    let (tested, _fake, _) = with_files(vec![], Some(&site)).await;
    let (folder, stop) = (folder(), Stop::default());
    let files = [File { id: 3, path: "Salt/CD 1/01.mp3".to_owned(), size: 700_000 }];
    let app = &tested.server.app;
    let task = task(&stop);
    let part = folder.path().join(".chapiton-3");
    let stopping = async {
        // As soon as something is on the disk.
        while fs::metadata(&part).map_or(0, |part| part.len()) == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        stop.now();
    };
    let work = torbox::fetch(app, "9", &files, folder.path(), &task);
    let (result, ()) = tokio::join!(work, stopping);
    assert!(matches!(result, Err(Error::Interrupted)), "{result:?}");
    let result = torbox::fetch(app, "9", &files, folder.path(), &task).await;
    assert!(matches!(result, Err(Error::Interrupted)));
    assert_eq!(site.seen().len(), 1);

    let task = self::task(&Stop::default());
    torbox::fetch(app, "9", &files, folder.path(), &task).await.unwrap();
    assert!(start(&site.seen()[1]) > 0, "what came before is kept");
    check_book(folder.path());
    tested.no_secret_came_out();
}

#[tokio::test]
async fn a_fetched_file_never_leaves_its_folder() {
    let site = Fake::start(|_| "abc".into_response()).await;
    let (tested, fake, _) = with_files(vec![], Some(&site)).await;
    let app = &tested.server.app;
    let (outer, task) = (folder(), task(&Stop::default()));
    let inner = outer.path().join("a/b");
    fs::create_dir_all(&inner).unwrap();
    let absolute = outer.path().join("x").to_str().unwrap().to_owned();
    for path in
        ["../x", "Salt/../../x", "..", ".", "", &absolute, "..\\x", "a/\u{0}", ".chapiton-4"]
    {
        let files = [("fine", 1), (path, 2)];
        let files = files.map(|(path, id)| File { id, path: path.to_owned(), size: 3 });
        let result = torbox::fetch(app, "9", &files, &inner, &task).await;
        assert_eq!(problem(result), Problem::BadRelease, "{path:?}");
    }
    assert!(names(outer.path()).is_empty() && fake.seen().is_empty());

    let files = [("1", 3), ("empty", 0), ("deep/2", 3)];
    let mut at = 0;
    let files = files.map(|(path, size)| {
        at += 1;
        File { id: at, path: path.to_owned(), size }
    });
    torbox::fetch(app, "9", &files, &inner, &task).await.unwrap();
    assert_eq!((names(outer.path()).len(), names(&inner).len()), (3, 3));
    assert_eq!(site.seen().len(), 2, "an empty file is not asked for");
}

// ------------------------------------------------------ Login of TorBox

#[tokio::test]
async fn a_login_with_a_code_needs_no_key() {
    let answers = Arc::new(Mutex::new(vec!["DEVICE_CODE_USED", "", "DEVICE_CODE_NOT_USED"]));
    let url = Arc::new(Mutex::new("https://torbox.example/oauth/device?code=AB12"));
    let page = Arc::clone(&url);
    let torbox = Fake::start(move |seen| match seen.path.as_str() {
        "/v1/api/user/auth/device/start" => said(json!({
            "device_code": "hush-device", "code": "AB12", "interval": 5, "expires_in": 600,
            "verification_url_complete": *page.lock().unwrap(),
        })),
        "/v1/api/user/auth/device/token" => {
            assert_eq!(seen.json(), json!({ "device_code": "hush-device" }));
            match answers.lock().unwrap().pop().unwrap() {
                "" => said(json!({ "access_token": TORBOX_KEY, "token_type": "bearer" })),
                code => refused(400, code),
            }
        }
        _ => said(json!({ "plan": 1 })),
    })
    .await;
    let tested = Tested::start(None, Some(&torbox)).await;
    let app = &tested.server.app;
    let check = async || {
        let path = "/services/torbox/login/check";
        let (status, body) = tested.admin(Method::POST, path, Value::Null).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body["state"].as_str().unwrap().to_owned()
    };
    let login = "/services/torbox/login";
    assert_eq!(check().await, "expired", "nobody started one");
    let (status, body) = tested.admin(Method::POST, login, Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({ "code": "AB12", "url": *url.lock().unwrap(), "interval_ms": 5000, "remaining_ms": 600_000 })
    );
    assert_eq!(check().await, "waiting");
    assert!(!is_set(app, Service::Torbox).await.unwrap());
    assert_eq!(check().await, "done");
    assert!(is_set(app, Service::Torbox).await.unwrap());
    assert_eq!(check().await, "expired");
    assert_eq!(tested.test("torbox", json!({})).await["ok"], true);
    assert_eq!(
        torbox.seen().last().unwrap().header("authorization"),
        format!("Bearer {TORBOX_KEY}")
    );

    tested.admin(Method::POST, login, Value::Null).await;
    assert_eq!(check().await, "expired", "somebody used the code");
    // This address becomes a link in the page of an administrator.
    *url.lock().unwrap() = "javascript:alert(1)";
    let (status, _) = tested.admin(Method::POST, login, Value::Null).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    tested.no_secret_came_out();
}
