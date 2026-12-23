//! A request from the wish to the library, then each accident on the way. The
//! other programs are one small server of the test, and nothing waits for real:
//! the tests change the dates of the database instead.
//!
//! Every secret has the word "hush" in it, as in `services.rs`.
#![allow(clippy::unwrap_used)]

mod common;

use std::{
    collections::HashMap,
    fs, io, mem,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex, Once},
    time::{Duration, Instant},
};

use axum::{
    Router,
    body::Bytes,
    extract::Request,
    http::{HeaderMap, Method, StatusCode},
    response::{IntoResponse, Response},
};
use chapiton::{
    Error, accounts,
    app::App,
    db::{self, Db},
    jobs::{self, Kind, Task},
    metadata::{self, Metadata},
    requests::{
        self, ALL, BY_STATE, Cleaning, IN_LIBRARY, IN_REQUESTS, KEPT, MINE, Rules, SEARCH, SHELVE,
        Shelving, TO_DO, WATCH, Wanted,
        choose::{self, Ranked, Verdict},
        shelve::{Shelved, Trust},
    },
    services::{Fixed, prowlarr::Release},
    text,
};
use common::{ADMIN, LISTENER, Server};
use http_body_util::BodyExt;
use rusqlite::{Connection, params, types::FromSql};
use serde_json::{Value, json};
use tempfile::TempDir;

const SECRET: &str = "hush";
const V1: &str = "/api/v1";
const MINUTE: i64 = 60 * 1000;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;
/// In the database.
const NOW: &str = "cast(unixepoch('subsec') * 1000 as integer)";
/// Between two looks at the downloads.
const LOOK: Duration = Duration::from_millis(1);
/// Of a release: 90 minutes with a good sound.
const SIZE: i64 = 43_000_000;

/// Of a private torrent, whatever its site says. Prowlarr gives it as a file.
const INFO: &str = "6:lengthi5e4:name4:book12:piece lengthi16384e6:pieces0:7:privatei1e";
const INFO_HASH: &str = "35ca431aedadb2e0e53adaa1e8f25824e089f62c";

/// The book that nearly every test asks for.
const SALT: &str = "B0SALT0001";
/// Another edition of it.
const SALT_AGAIN: &str = "B0SALT0002";
/// A French one, whose title says no language.
const ATLAS: &str = "B0ATLAS001";
const FRENCH_SITE: &str = "Vieux Quai";
/// The first volume of a series.
const TIDES: &str = "B0TIDES001";

// ------------------------------------------------------- Other programs

/// Everything that the test program writes in its log, at every level.
fn log() -> &'static Mutex<Vec<u8>> {
    static LOG: Mutex<Vec<u8>> = Mutex::new(Vec::new());
    static START: Once = Once::new();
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

struct Seen {
    method: Method,
    path: String,
    query: HashMap<String, String>,
    headers: HeaderMap,
    body: Bytes,
}

impl Seen {
    fn query(&self, name: &str) -> &str {
        self.query.get(name).map_or("", String::as_str)
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

/// A release that an indexer knows. Its files are only there once a program
/// has downloaded it.
#[derive(Clone)]
struct Known {
    title: &'static str,
    hash: String,
    indexer: i64,
    seeders: i64,
    files: Vec<(&'static str, Vec<u8>)>,
}

fn known(title: &'static str, letter: char) -> Known {
    let files =
        vec![("Salt/1.mp3", b"a sound".to_vec()), ("Salt/2.mp3", b"another sound".to_vec())];
    Known { title, hash: hash(letter), indexer: 1, seeders: 4, files }
}

fn hash(letter: char) -> String {
    letter.to_string().repeat(40)
}

#[derive(Default)]
struct Programs {
    releases: Vec<Known>,
    /// Names of the indexers, by number. The even ones are private.
    sites: Vec<(i64, &'static str)>,
    /// The first one became private too.
    is_private_now: bool,
    /// What the first one answers instead of a torrent, or to a search: a status,
    /// and when to come back.
    fetch_limit: Option<(u16, &'static str)>,
    /// Only for the titles that end like this.
    limited_title: &'static str,
    search_limit: Option<(u16, &'static str)>,
    /// These sites give an error to a search.
    silent: Vec<i64>,
    /// The sites say the info hash of what they have as a file.
    says_hashes: bool,
    /// All that the server was told: this site has this torrent, and is private.
    told: Vec<(String, (i64, &'static str), bool)>,
    /// An administrator allowed that TorBox gets the private torrents of these. The
    /// number is the one that each had since, or 0 if it had several.
    allowed: Vec<(i64, &'static str)>,
    /// What TorBox got and must not have.
    leaked: Vec<String>,
    /// These programs answer with an error of their own.
    down: Vec<&'static str>,
    /// The answer to this address waits as long as it is written here.
    held: &'static str,
    /// An answer waits for that now.
    is_waiting: bool,
    /// What was asked, without the reads.
    done: Vec<String>,
    /// Queries of the searches of the first site.
    queries: Vec<String>,
    /// How many searches there were on all of them.
    searches: usize,
    torrents: Vec<Value>,
    items: Vec<Value>,
    /// TorBox never tells more about this one than its list does.
    broken: i64,
    /// How many files TorBox began to give.
    sent: usize,
    /// Where qBittorrent has its files, on this machine.
    disk: PathBuf,
}

impl Programs {
    fn row(&mut self, hash: &str) -> &mut Value {
        self.torrents.iter_mut().find(|row| row["hash"] == hash).unwrap()
    }

    fn files(&self, hash: &str) -> Vec<(&'static str, Vec<u8>)> {
        self.releases.iter().find(|known| known.hash == hash).unwrap().files.clone()
    }

    /// qBittorrent has all of it, and gives it to others.
    fn finish(&mut self, letter: char) {
        let hash = hash(letter);
        for (path, content) in self.files(&hash) {
            let path = self.disk.join("chapiton").join(&hash).join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }
        let row = self.row(&hash);
        row["progress"] = json!(1.0);
        row["state"] = json!("stalledUP");
    }

    /// TorBox has all of it.
    fn finish_item(&mut self, id: i64) {
        let hash = self.item(id)["hash"].as_str().unwrap().to_owned();
        let files = self.files(&hash).into_iter().enumerate();
        let files: Vec<_> = files
            .map(|(id, (name, content))| json!({ "id": id, "name": name, "size": content.len() }))
            .collect();
        let whole = json!({ "progress": 1.0, "download_present": true, "download_finished": true,
            "download_state": "completed", "files": files });
        self.item(id).as_object_mut().unwrap().extend(whole.as_object().unwrap().clone());
    }

    fn item(&mut self, id: i64) -> &mut Value {
        self.items.iter_mut().find(|item| item["id"] == id).unwrap()
    }

    fn is_private(&self, site: i64) -> bool {
        site % 2 == 0 || site == 1 && self.is_private_now
    }

    fn tell(&mut self, hash: &str, site: i64, is_private: bool) {
        let name = self.name(site);
        let fact = (hash.to_owned(), (site, name), is_private || self.is_private(site));
        if !self.told.contains(&fact) {
            self.told.push(fact);
        }
    }

    /// Whether TorBox may have this torrent, by the rules that people read. A site is
    /// its name. If nobody has it now, the one with its number may be the same site.
    fn is_leak(&self, hash: &str) -> bool {
        let of_it = self.told.iter().filter(|(other, ..)| other == hash);
        let mut facts = of_it.map(|(_, (number, name), private)| {
            let named = self.sites.iter().find(|one| one.1 == *name);
            let today = named.or_else(|| self.sites.iter().find(|one| one.0 == *number));
            let is_private = *private || today.is_some_and(|one| self.is_private(one.0));
            !is_private || self.allowed.iter().any(|one| one.1 == *name)
        });
        !facts.all(|may| may)
    }

    fn name(&self, site: i64) -> &'static str {
        self.sites.iter().find(|one| one.0 == site).unwrap().1
    }

    fn count(&self, done: &str) -> usize {
        self.done.iter().filter(|other| other.starts_with(done)).count()
    }
}

fn answer(value: Value) -> Response {
    axum::Json(value).into_response()
}

fn failure(status: u16, value: Value) -> Response {
    (StatusCode::from_u16(status).unwrap(), axum::Json(value)).into_response()
}

fn limited((status, later): (u16, &'static str)) -> Response {
    let mut answer = failure(status, json!({ "message": "hush" }));
    if !later.is_empty() {
        answer.headers_mut().insert("retry-after", later.parse().unwrap());
    }
    answer
}

fn respond(state: &mut Programs, seen: &Seen) -> Response {
    let is_down = |name| state.down.contains(&name);
    let path = seen.path.as_str();
    if let Some(asin) = path.strip_prefix("/1.0/catalog/products/") {
        return if is_down("audible") { failure(500, json!({})) } else { catalogue(asin) };
    }
    if let Some(path) = path.strip_prefix("/api/v2/") {
        return if is_down("qbittorrent") {
            failure(500, json!(null))
        } else {
            qbittorrent(state, path, seen)
        };
    }
    if let Some(path) = path.strip_prefix("/v1/api/") {
        return if is_down("torbox") { refused(503) } else { torbox(state, path, seen) };
    }
    if let Some(file) = path.strip_prefix("/file/") {
        state.sent += 1;
        let (item, file) = file.split_once('/').unwrap();
        let hash = state.item(item.parse().unwrap())["hash"].as_str().unwrap().to_owned();
        return state.files(&hash)[file.parse::<usize>().unwrap()].1.clone().into_response();
    }
    if is_down("prowlarr") { failure(500, json!({})) } else { prowlarr(state, path, seen) }
}

fn catalogue(asin: &str) -> Response {
    let title = match asin {
        SALT | SALT_AGAIN => "The Salt Road: A Novel".to_owned(),
        ATLAS => "Atlas".to_owned(),
        TIDES => "Low Lantern".to_owned(),
        _ => match asin.strip_prefix("B0BOOK0") {
            Some(number) => format!("Book {number}"),
            None => return failure(404, json!({})),
        },
    };
    let (language, author) =
        if asin == ATLAS { ("french", "Zoé Durand") } else { ("english", "Ada Fields") };
    let mut authors = vec![json!({ "asin": "B0AUTHOR00", "name": author })];
    if asin == SALT {
        authors.insert(0, json!({ "name": "Zoé Petit - translator" }));
    }
    answer(json!({ "product": {
        "asin": asin, "title": title, "language": language, "runtime_length_min": 90,
        "content_delivery_type": "SinglePartBook", "release_date": "2023-04-05",
        "authors": authors,
        "product_images": { "500": "https://img.example/1.jpg" },
        "series": (asin == TIDES).then(|| json!([{ "title": "The Tides", "sequence": "1" }])),
    } }))
}

fn prowlarr(state: &mut Programs, path: &str, seen: &Seen) -> Response {
    assert_eq!(seen.headers["x-api-key"], "hush-prowlarr");
    match path {
        "/api/v1/indexer" => {
            let indexer = |(id, name): &(i64, &str)| {
                let privacy = if state.is_private(*id) { "private" } else { "public" };
                let language = if *name == FRENCH_SITE { "fr-FR" } else { "en-US" };
                json!({ "id": id, "name": name, "enable": true, "protocol": "torrent",
                    "privacy": privacy, "language": language })
            };
            answer(state.sites.iter().map(indexer).collect())
        }
        "/api/v1/search" => {
            state.searches += 1;
            if seen.query("indexerIds") == "1" {
                state.queries.push(seen.query("query").to_owned());
            }
            let indexer: i64 = seen.query("indexerIds").parse().unwrap();
            if let Some(limit) = state.search_limit.filter(|_| indexer == 1) {
                return limited(limit);
            }
            if state.silent.contains(&indexer) {
                return failure(500, json!({ "message": "hush" }));
            }
            let is_asked_for = |known: &&Known| {
                let number = known.title.strip_prefix("Good book ");
                number
                    .is_none_or(|number| seen.query("query").split(' ').any(|word| word == number))
            };
            let there = state.releases.iter().filter(|known| known.indexer == indexer);
            let there: Vec<_> = there.filter(is_asked_for).cloned().collect();
            for known in &there {
                if known.hash != INFO_HASH || state.says_hashes {
                    state.tell(&known.hash, indexer, false);
                }
            }
            let release = |known: &Known| {
                let magnet =
                    format!("magnet:?xt=urn:btih:{}&tr=https://t.example/hush/a", known.hash);
                let host = seen.headers["host"].to_str().unwrap();
                let file = format!(
                    "http://{host}/{indexer}/download?apikey=hush-prowlarr&link=hush-b&file={}",
                    known.title
                );
                let is_file = known.hash == INFO_HASH;
                let guid =
                    format!("https://site.example/{}/{}?passkey=hush", known.hash, known.title);
                json!({ "guid": guid,
                    "title": known.title, "size": SIZE, "age": 12,
                    "seeders": known.seeders, "protocol": "torrent",
                    "infoHash": state.says_hashes.then_some(&known.hash),
                    "magnetUrl": (!is_file).then_some(magnet),
                    "downloadUrl": is_file.then_some(file) })
            };
            answer(there.iter().map(release).collect())
        }
        path if path.ends_with("/download") => {
            state.done.push(format!("prowlarr file {}", &path[1..2]));
            if state.down.contains(&"file") {
                return failure(500, json!({ "message": "hush" }));
            }
            if let Some(limit) = state.fetch_limit.filter(|_| {
                path == "/1/download" && seen.query("file").ends_with(state.limited_title)
            }) {
                return limited(limit);
            }
            state.tell(INFO_HASH, path[1..2].parse().unwrap(), true);
            format!("d8:announce28:https://t.example/hush/a/b/c4:infod{INFO}ee").into_response()
        }
        other => panic!("{other}"),
    }
}

/// A field of a form that has files.
fn part<'a>(body: &'a str, name: &str) -> &'a str {
    let after = body.split(&format!("name=\"{name}\"\r\n\r\n")).nth(1);
    after.map_or("", |after| after.split("\r\n").next().unwrap())
}

fn hash_in(body: &str) -> String {
    let after = body.split("urn:btih:").nth(1).or_else(|| body.split("urn%3Abtih%3A").nth(1));
    after.map_or(INFO_HASH, |hash| &hash[..40]).to_owned()
}

fn qbittorrent(state: &mut Programs, path: &str, seen: &Seen) -> Response {
    match path {
        "auth/login" => {
            (StatusCode::NO_CONTENT, [("set-cookie", "SID=hush; path=/")]).into_response()
        }
        "app/webapiVersion" => "2.11.2".into_response(),
        "app/defaultSavePath" => "/downloads".into_response(),
        "torrents/info" => {
            let category = seen.query("category");
            let mut rows = state.torrents.clone();
            rows.retain(|row| category.is_empty() || row["category"] == category);
            rows.sort_by_key(|row| row["hash"].to_string());
            let number = |name| seen.query(name).parse::<usize>().unwrap();
            answer(rows.into_iter().skip(number("offset")).take(number("limit")).collect())
        }
        "torrents/files" => {
            let files = state.files(seen.query("hash")).into_iter().enumerate();
            let file = |(index, (name, content)): (usize, (&str, Vec<u8>))| json!({ "index": index, "name": name, "size": content.len(), "priority": 1 });
            answer(files.map(file).collect())
        }
        "torrents/add" if state.down.contains(&"full") => failure(429, json!(null)),
        "torrents/add" if state.down.contains(&"qbittorrent add") => failure(500, json!(null)),
        "torrents/add" => {
            let hash = hash_in(&seen.text());
            state.done.push(format!("qbittorrent add {hash}"));
            if state.torrents.iter().any(|row| row["hash"] == hash) {
                return "Fails.".into_response();
            }
            state.torrents.push(json!({ "hash": hash, "category": part(&seen.text(), "category"),
                "state": "downloading", "progress": 0.0, "size": 4000, "eta": 90,
                "save_path": part(&seen.text(), "savepath") }));
            "Ok.".into_response()
        }
        "torrents/delete" if state.down.contains(&"qbittorrent delete") => {
            failure(500, json!(null))
        }
        "torrents/delete" => {
            let body = seen.text();
            let gone = |row: &Value| body.contains(row["hash"].as_str().unwrap());
            let gone: Vec<_> = state.torrents.extract_if(.., |row| gone(row)).collect();
            let with_files = body.contains("deleteFiles=true");
            for row in gone {
                let hash = row["hash"].as_str().unwrap();
                state.done.push(format!("qbittorrent delete {hash} {with_files}"));
                if with_files {
                    let _ = fs::remove_dir_all(state.disk.join("chapiton").join(hash));
                }
            }
            "".into_response()
        }
        other => panic!("{other}"),
    }
}

fn said(data: Value) -> Response {
    answer(json!({ "success": true, "error": null, "detail": "hush", "data": data }))
}

fn refused(status: u16) -> Response {
    let code = if status == 404 { "ITEM_NOT_FOUND" } else { "DATABASE_ERROR" };
    failure(status, json!({ "success": false, "error": code, "detail": "hush", "data": null }))
}

/// The numbers start at 50.
fn torbox(state: &mut Programs, path: &str, seen: &Seen) -> Response {
    let json = || serde_json::from_slice::<Value>(&seen.body).unwrap();
    let place =
        |state: &Programs, id: &Value| state.items.iter().position(|item| item["id"] == *id);
    match path {
        "downloads/mylist" => {
            let ids: Vec<_> = seen.query("torrent_id").split(',').collect();
            let mut items = state.items.clone();
            items.retain(|item| ids == [""] || ids.contains(&&*item["id"].to_string()));
            items.reverse();
            items.truncate(seen.query("limit").parse().unwrap());
            if items.is_empty() { refused(404) } else { said(json!(items)) }
        }
        "torrents/myitem" if seen.query("id") == state.broken.to_string() => refused(500),
        "torrents/myitem" => match place(state, &serde_json::from_str(seen.query("id")).unwrap()) {
            Some(at) => said(state.items[at].clone()),
            None => refused(404),
        },
        "torrents/createtorrent" if state.down.contains(&"full") => {
            failure(429, json!({ "success": false, "error": "ACTIVE_LIMIT", "detail": "hush" }))
        }
        "torrents/createtorrent" => {
            let hash = hash_in(&seen.text());
            state.done.push(format!("torbox add {hash}"));
            if state.is_leak(&hash) {
                state.leaked.push(hash.clone());
            }
            if state.down.contains(&"torbox add") {
                return refused(500);
            }
            let known = state.items.iter().find(|item| item["hash"] == hash);
            let id =
                known.map_or(50 + state.items.len() as i64, |item| item["id"].as_i64().unwrap());
            if known.is_none() {
                state.items.push(json!({ "id": id, "download_type": "torrent", "hash": hash,
                    "tags": null, "created_at": format!("2026-01-{:02}T00:00:00Z", id - 40),
                    "download_state": "downloading", "progress": 0.0, "size": 700, "eta": 30.0,
                    "cached": false }));
            }
            said(json!({ "torrent_id": id, "hash": hash }))
        }
        "torrents/edittorrent" => {
            let at = place(state, &json()["torrent_id"]).unwrap();
            state.items[at]["tags"] = json()["tags"].clone();
            said(json!(null))
        }
        "torrents/controltorrent" if state.down.contains(&"torbox delete") => refused(500),
        "torrents/controltorrent" => {
            assert_eq!(json()["operation"], "delete");
            let at = place(state, &json()["torrent_id"]).unwrap();
            state.done.push(format!("torbox delete {}", json()["torrent_id"]));
            state.items.remove(at);
            said(json!(null))
        }
        "queued/getqueued" => refused(404),
        "torrents/requestdl" => said(json!(format!(
            "http://{}/file/{}/{}?key=hush",
            seen.headers["host"].to_str().unwrap(),
            seen.query("torrent_id"),
            seen.query("file_id")
        ))),
        other => panic!("{other}"),
    }
}

async fn play(state: Arc<Mutex<Programs>>) -> String {
    let handler = move |request: Request| {
        let state = Arc::clone(&state);
        async move {
            let (parts, body) = request.into_parts();
            let url = reqwest::Url::parse(&format!("http://x{}", parts.uri)).unwrap();
            let mut query = HashMap::<String, String>::new();
            for (name, value) in url.query_pairs().into_owned() {
                let known = query.entry(name).or_default();
                *known = if known.is_empty() { value } else { format!("{known},{value}") };
            }
            let body = body.collect().await.unwrap().to_bytes();
            let (method, path) = (parts.method, parts.uri.path().to_owned());
            let seen = Seen { method, path, query, headers: parts.headers, body };
            let response = respond(&mut state.lock().unwrap(), &seen);
            tracing::trace!(method = %seen.method, "the program answers");
            loop {
                {
                    let mut state = state.lock().unwrap();
                    if state.held.is_empty() || !seen.path.ends_with(state.held) {
                        return response;
                    }
                    state.is_waiting = true;
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        }
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let router = Router::new().fallback(handler);
    tokio::spawn(async move { axum::serve(listener, router).await });
    address
}

// --------------------------------------------------------------- Rules

/// The first word of the title is the verdict.
fn rank(_: &Wanted, releases: Vec<Release>) -> Vec<Ranked> {
    // The real one may take a second. This panics on a thread that also answers
    // to people.
    tokio::runtime::Handle::current().block_on(async {});
    let rank = |release: Release| {
        let (verdict, reasons) = match release.title.split(' ').next() {
            Some("Good") => (Verdict::Good, vec!["same_title"]),
            Some("Maybe") => (Verdict::Doubtful, vec!["no_author"]),
            _ => (Verdict::Wrong, vec!["other_title"]),
        };
        Ranked { release, verdict, reasons }
    };
    let mut ranked: Vec<_> = releases.into_iter().map(rank).collect();
    let place = |one: &Ranked| {
        ["same_title", "no_author", "other_title"]
            .iter()
            .position(|reason| *reason == one.reasons[0])
    };
    ranked.sort_by(|a, b| (place(a), &a.release.title).cmp(&(place(b), &b.release.title)));
    ranked
}

/// Copies the first file. "wrong" in its content is another book, and "strange"
/// needs a person. A file called "full" in the folder of the server is a disk
/// without any room, and one called "panics" cuts it in the middle.
fn shelve<'a>(
    app: &'a App,
    _: &'a Task,
    source: &'a Path,
    book: &'a Wanted,
    folder: i64,
    trust: Trust,
) -> Shelving<'a> {
    Box::pin(async move {
        let sound = fs::read_to_string(source.join("Salt/1.mp3"))?;
        if app.data_dir.join("full").exists() {
            return Err(Error::DiskFull);
        }
        if app.data_dir.join("panics").exists() {
            fs::write(hidden(app, book, folder).await?, sound)?;
            panic!("a crash of the test");
        }
        if sound.contains("wrong") {
            return Ok(Shelved::Refused("wrong_book"));
        }
        if sound.contains("strange") && trust == Trust::Nobody {
            return Ok(Shelved::Doubtful("doubtful_title"));
        }
        let (asin, title) = (book.metadata.asin.clone(), book.metadata.title.clone());
        let item = app.db.write(move |t| {
            let sql = "select path from library_folder where id = ?1";
            let path: String = t.query_row(sql, [folder], |row| row.get(0))?;
            let count: i64 = t.query_row("select count(*) from item", [], |row| row.get(0))?;
            let name = format!("{title} {count}.mp3");
            fs::write(Path::new(&path).join(&name), sound)?;
            let values = params![title, text::key(&title), asin, folder, name];
            Ok(t.query_row(ADD_BOOK, values, |row| row.get(0))?)
        });
        Ok(Shelved::Done(item.await?))
    })
}

/// What a run that is cut leaves in the library.
async fn hidden(app: &App, book: &Wanted, folder: i64) -> chapiton::Result<PathBuf> {
    let sql = "select path from library_folder where id = ?1";
    let read = app.db.read(move |c| Ok(c.query_row(sql, [folder], |row| row.get::<_, String>(0))?));
    Ok(Path::new(&read.await?).join(format!(".{}", book.metadata.asin.clone().unwrap())))
}

fn clean<'a>(app: &'a App, book: &'a Wanted, folder: i64) -> Cleaning<'a> {
    Box::pin(async move {
        let _ = fs::remove_file(hidden(app, book, folder).await?);
        Ok(())
    })
}

const ADD_BOOK: &str = "insert into item (library_id, title, sort_title, author, match_key, asin,
         duration_ms, folder_id, path, added_at)
     values (1, ?1, ?2, 'Ada Fields', ?2, ?3, 5400000, ?4, ?5, 0) returning id";

// --------------------------------------------------------------- World

/// Never a real service.
fn only_ask(server: &Server, address: &str) {
    server.app.outside.fix(Fixed {
        audible: Some(address.to_owned()),
        torbox: address.to_owned(),
        strangers: vec![address.trim_start_matches("http://").parse().unwrap()],
        patience: Duration::from_secs(3),
    });
}

struct World {
    server: Server,
    /// The disk of the books and of the downloads.
    media: TempDir,
    programs: Arc<Mutex<Programs>>,
    address: String,
    /// Everything that was answered to anybody.
    said: Mutex<String>,
}

const ALL_PROGRAMS: [&str; 3] = ["prowlarr", "qbittorrent", "torbox"];

impl World {
    /// With Prowlarr and qBittorrent, and these releases on a public site.
    async fn start(releases: Vec<Known>) -> Self {
        Self::with(&["prowlarr", "qbittorrent"], releases).await
    }

    async fn back_up(&self) -> String {
        let (status, backup) = self.admin(Method::POST, "/backups", Value::Null).await;
        assert_eq!(status, StatusCode::CREATED);
        backup["name"].as_str().unwrap().to_owned()
    }

    async fn restore(&mut self, name: &str) {
        let path = format!("/backups/{name}/restore");
        assert_eq!(self.admin(Method::POST, &path, Value::Null).await.0, StatusCode::OK);
        self.sign_in().await;
    }

    /// With the server stopped: the data of another one, made of this backup. It may
    /// have the same content as this one before.
    fn restore_by_command(&self, name: &str, is_in_place: bool) -> TempDir {
        let data = TempDir::new().unwrap();
        if is_in_place {
            let live = Connection::open(self.server.dir.path().join("test.db")).unwrap();
            let copy = data.path().join("chapiton.db").to_str().unwrap().to_owned();
            live.execute("vacuum into ?1", [copy]).unwrap();
        }
        let output = Command::new(env!("CARGO_BIN_EXE_chapiton"))
            .arg("restore")
            .arg(self.server.dir.path().join("backups").join(name))
            .env("CHAPITON_DATA", data.path())
            .output()
            .unwrap();
        let errors = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{errors}");
        self.said.lock().unwrap().push_str(&errors);
        data
    }

    /// A person needs a program to ask for a book. It is taken away before the search.
    async fn without_a_program(releases: Vec<Known>, sites: &[(i64, &'static str)]) -> Self {
        let world = Self::asleep(&["prowlarr", "torbox"], releases).await;
        world.programs(|programs| programs.sites = sites.to_vec());
        world.ask(SALT).await;
        world.admin(Method::DELETE, "/services/torbox", Value::Null).await;
        world.wake_up();
        world.until("(select searches = 1 from request)").await;
        world
    }

    /// No job ever runs again. The looks at a download never end by themselves.
    async fn stop(&self) {
        mem::forget(self.server.app.jobs.halt().await);
    }

    /// The computer starts again, with the same data.
    async fn restart(&mut self) {
        self.stop().await;
        let data = TempDir::new().unwrap();
        let before = Connection::open(self.server.dir.path().join("test.db")).unwrap();
        let copy = data.path().join("test.db").to_str().unwrap().to_owned();
        before.execute("vacuum into ?1", [copy]).unwrap();
        let server = Server::on(data, "test.db");
        let before = mem::replace(&mut self.server, server);
        (self.server.admin, self.server.listener) = (before.admin, before.listener);
        only_ask(&self.server, &self.address);
        self.wake_up();
    }

    /// Only these sites have this torrent now, and the request looks for it again.
    async fn search_again(&self, sites: &[i64]) {
        self.programs(|programs| programs.releases = on_sites(sites));
        let searches: i64 = self.one("select searches from request").await;
        self.change("update request set looked_at = 0").await;
        self.next_job().await;
        // Or a program has it at once.
        let is_over = format!("searches > {searches} or state = 'downloading'");
        self.until(&format!("(select {is_over} from request)")).await;
    }

    /// The usual one if there is no rule.
    async fn rule(&self, name: &str, rule: Value) -> StatusCode {
        let body = json!({ "name": name, "rule": rule });
        self.admin(Method::PUT, "/requests/trackers", body).await.0
    }

    async fn trackers(&self) -> Value {
        self.admin(Method::GET, "/requests/trackers", Value::Null).await.1
    }

    async fn allow_private(&self, site: i64) {
        let name = self.programs(|programs| programs.name(site));
        assert_eq!(self.rule(name, may_have_private(&["torbox"])).await, StatusCode::NO_CONTENT);
        self.programs(|programs| {
            programs.allowed.retain(|one| one.1 != name);
            programs.allowed.push((site, name));
        });
    }

    /// Those of its old names too, which only Prowlarr knows.
    async fn forbid_private(&self, site: i64) {
        let name = self.programs(|programs| programs.name(site));
        let status = self.rule(name, Value::Null).await;
        self.programs(|programs| {
            if programs.down.contains(&"prowlarr") {
                // Nothing was allowed for a name that is not known.
                assert!([StatusCode::NO_CONTENT, StatusCode::BAD_GATEWAY].contains(&status));
                return programs.allowed.retain(|one| one.1 != name);
            }
            assert_eq!(status, StatusCode::NO_CONTENT);
            let sites = programs.sites.clone();
            let is_there = |name| sites.iter().any(|one| one.1 == name);
            programs.allowed.retain(|one| one.1 != name && (one.0 != site || is_there(one.1)));
        });
    }

    /// No search runs, and none has to.
    async fn until_quiet(&self) {
        let sql = format!(
            "not exists (select 1 from job where kind = '{}'
                 and (state = 'running' or state = 'queued' and run_at <= {NOW}))",
            SEARCH.name
        );
        self.until(&sql).await;
    }

    /// Some of what may change while a book is looked for.
    async fn changes(&mut self, chance: &mut Chance, names: &[&'static str]) {
        const TITLES: [&str; 6] =
            ["Good one", "Good two", "Good three", "Good four", "Good five", "Good six"];
        self.programs(|programs| {
            // The number of a public site is odd.
            if chance.is_one_in(4) {
                let at = chance.below(programs.sites.len());
                let is_known = |sites: &[(i64, _)], name| sites.iter().any(|one| one.1 == name);
                let name = names[chance.below(names.len())];
                if !is_known(&programs.sites, name) {
                    programs.sites[at].1 = name;
                }
            }
            if chance.is_one_in(4) {
                let at = chance.below(programs.sites.len());
                let number = 1 + chance.below(9) as i64;
                if programs.sites.iter().all(|one| one.0 != number) {
                    let name = programs.sites[at].1;
                    programs.sites[at].0 = number;
                    let mut allowed = programs.allowed.iter_mut();
                    allowed.find(|one| one.1 == name).into_iter().for_each(|one| one.0 = 0);
                }
            }
            programs.is_private_now = chance.is_one_in(4);
            programs.says_hashes = chance.is_one_in(2);
            programs.down = chance.some(&["full", "torbox add", "prowlarr"], 6);
            let sites: Vec<_> = programs.sites.iter().map(|one| one.0).collect();
            programs.silent = chance.some(&sites, 4);
            programs.releases.clear();
            for letter in 'a'..='f' {
                let title = TITLES[chance.below(TITLES.len())];
                for site in chance.some(&sites, 3) {
                    let seeders = chance.below(9) as i64;
                    let it = if letter == 'f' { as_file(title) } else { known(title, letter) };
                    programs.releases.push(Known { indexer: site, seeders, ..it });
                }
            }
        });
        let sites = self.programs(|programs| programs.sites.clone());
        let is_down = self.programs(|programs| programs.down.contains(&"prowlarr"));
        let site = sites[chance.below(sites.len())].0;
        match chance.below(3) {
            0 if !is_down => self.allow_private(site).await,
            1 => self.forbid_private(site).await,
            _ => {}
        }
        // Nobody wants one of them any more.
        if chance.is_one_in(3) {
            self.change("update request set left_at = 1 where id = (select max(id) from request)")
                .await;
            self.an_hour_passes().await;
        }
        if chance.is_one_in(12) {
            self.restart().await;
        }
    }

    /// Nobody has a session after a restore.
    async fn sign_in(&mut self) {
        let session =
            |person| self.server.app.db.write(move |t| accounts::create_session(t, person, "test"));
        let (admin, listener) = (session(ADMIN).await.unwrap(), session(LISTENER).await.unwrap());
        (self.server.admin, self.server.listener) = (admin, listener);
    }

    async fn with(services: &[&'static str], releases: Vec<Known>) -> Self {
        let world = Self::asleep(services, releases).await;
        world.wake_up();
        world
    }

    /// No job runs yet.
    async fn asleep(services: &[&'static str], releases: Vec<Known>) -> Self {
        log();
        let server = Server::start().await;
        let media = TempDir::new().unwrap();
        let [books, disk] = ["books", "torrents"].map(|name| media.path().join(name));
        fs::create_dir_all(&books).unwrap();
        fs::create_dir_all(&disk).unwrap();
        let sites = vec![(1, "Harbour"), (2, "Quiet Pier")];
        let programs = Programs { releases, sites, disk, ..Default::default() };
        let programs = Arc::new(Mutex::new(programs));
        let address = play(Arc::clone(&programs)).await;
        only_ask(&server, &address);
        let path = books.to_str().unwrap().to_owned();
        server
            .app
            .db
            .write(move |t| {
                t.execute("insert into library (id, name, created_at) values (1, 'Books', 0)", [])?;
                t.execute("insert into library_folder values (7, 1, ?1)", [path])?;
                Ok(())
            })
            .await
            .unwrap();
        let world = Self { server, media, programs, address, said: Mutex::default() };
        for service in services {
            world.set(service).await;
        }
        world
    }

    fn wake_up(&self) {
        self.wake_up_with(Rules { rank, shelve, clean, look: LOOK });
    }

    fn wake_up_with(&self, rules: Rules) {
        requests::set_rules(&self.server.app, rules);
        let kinds: &'static [&'static Kind] = &[&SEARCH, &WATCH, &SHELVE];
        let (pause, grace) = (Duration::ZERO, Duration::from_millis(30));
        jobs::start_with(
            &self.server.app,
            jobs::Rules { kinds, plan: requests::plan, pause, grace },
        );
    }

    async fn set(&self, service: &str) {
        let mut body = json!({ "key": format!("hush-{service}") });
        if service != "torbox" {
            body["address"] = json!(self.address);
        }
        if service == "qbittorrent" {
            body = json!({ "address": self.address, "username": "me", "password": "hush" });
        }
        let path = format!("/services/{service}");
        assert_eq!(self.admin(Method::PUT, &path, body).await.0, StatusCode::OK);
    }

    fn programs<T>(&self, change: impl FnOnce(&mut Programs) -> T) -> T {
        change(&mut self.programs.lock().unwrap())
    }

    async fn call(
        &self,
        token: &str,
        method: Method,
        path: &str,
        body: Value,
    ) -> (StatusCode, Value) {
        let body = (!body.is_null()).then_some(body);
        let answer = self.server.call(token, method, &format!("{V1}{path}"), body).await;
        self.said.lock().unwrap().push_str(&answer.1.to_string());
        answer
    }

    async fn admin(&self, method: Method, path: &str, body: Value) -> (StatusCode, Value) {
        self.call(&self.server.admin, method, path, body).await
    }

    async fn listener(&self, method: Method, path: &str, body: Value) -> (StatusCode, Value) {
        self.call(&self.server.listener, method, path, body).await
    }

    /// The listener asks. Gives the number of the request.
    async fn ask(&self, asin: &str) -> i64 {
        let (status, body) =
            self.listener(Method::POST, "/requests", json!({ "asin": asin })).await;
        assert!(status.is_success(), "{status} {body}");
        body["request"]["id"].as_i64().unwrap()
    }

    /// The first request, as an administrator sees it.
    async fn first(&self) -> Value {
        let (status, body) = self.admin(Method::GET, "/requests/all", Value::Null).await;
        assert_eq!(status, StatusCode::OK);
        body["items"][0].clone()
    }

    /// What the administrator sees names the release that they speak about.
    async fn seen(&self) -> Value {
        json!({ "key": self.first().await["release_key"] })
    }

    /// The listener does not want it any more.
    async fn take_back(&self, id: i64) {
        let path = format!("/requests/{id}");
        let (status, body) = self.listener(Method::DELETE, &path, Value::Null).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    }

    /// Why the listener may not ask for this book now.
    async fn refusal(&self, asin: &str) -> Value {
        let ask = json!({ "asin": asin });
        let (status, body) = self.listener(Method::POST, "/requests", ask).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        body["reason"].clone()
    }

    async fn an_hour_passes(&self) {
        let sql = format!(
            "update recent_ask set asked_at = asked_at - {HOUR} - 1;
             update request set left_at = left_at - {HOUR} - 1"
        );
        self.change(&sql).await;
    }

    /// What waits for an administrator.
    async fn to_do(&self) -> Vec<Value> {
        let (_, all) = self.admin(Method::GET, "/requests/all?to_do=true", Value::Null).await;
        all["items"].as_array().unwrap().clone()
    }

    /// And a moment: what moved within this millisecond stood still for a day too.
    async fn a_day_passes(&self) {
        let sql = format!("update request set moved_at = moved_at - {}", 24 * HOUR + 1);
        self.change(&sql).await;
    }

    /// All the dates get older.
    async fn pass(&self, time: i64) {
        let dates = [
            ("job", "run_at created_at started_at finished_at"),
            ("request", "created_at updated_at moved_at looked_at next_at left_at"),
            ("request_person", "asked_at"),
            ("recent_ask", "asked_at"),
            ("refused_release", "created_at"),
            ("download", "seen_at moved_at doubt_at stuck_at created_at"),
            ("tracker_pause", "until"),
        ];
        let older = |(table, columns): (&str, &str)| {
            let columns = columns.split(' ').map(|name| format!("{name} = {name} - {time}"));
            format!("update {table} set {};", columns.collect::<Vec<_>>().join(", "))
        };
        self.change(&dates.map(older).concat()).await;
    }

    /// All that happens within this time happens now. The looks at a download never
    /// end, so they do not count.
    async fn live(&self, mut time: i64) {
        let counts = format!(
            "(kind <> '{}' or not exists
                 (select 1 from download where state in ('active', 'leaving')))",
            WATCH.name
        );
        let is_quiet = format!(
            "not exists (select 1 from job where {counts}
                 and (state = 'running' or state = 'queued' and run_at <= {NOW}))"
        );
        let next =
            format!("select min(run_at) - {NOW} from job where state = 'queued' and {counts}");
        while time > 0 {
            self.until(&is_quiet).await;
            let step = self.one::<Option<i64>>(&next).await.unwrap_or(time).clamp(1, time);
            self.pass(step).await;
            time -= step;
        }
        self.until(&is_quiet).await;
    }

    async fn post(&self, path: &str, body: Value) {
        let (status, body) = self.admin(Method::POST, path, body).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{path} {body}");
    }

    async fn one<T: FromSql + Send + 'static>(&self, sql: &str) -> T {
        let sql = sql.to_owned();
        let read = self.server.app.db.read(move |c| Ok(c.query_row(&sql, [], |row| row.get(0))?));
        read.await.unwrap()
    }

    /// Like a person who has the database, or the time that passes.
    async fn change(&self, sql: &str) {
        let sql = sql.to_owned();
        self.server.app.db.write(move |t| Ok(t.execute_batch(&sql)?)).await.unwrap();
        self.server.app.jobs.wake();
    }

    /// The jobs that wait for a date run now.
    async fn next_job(&self) {
        // The one that runs may still add its next run.
        let runs = "exists (select 1 from job where state = 'running' and kind <> '";
        self.until(&format!("not {runs}{}')", WATCH.name)).await;
        self.change("update job set run_at = 0 where state = 'queued'").await;
    }

    async fn until(&self, sql: &str) {
        let start = Instant::now();
        while !self.one::<bool>(&format!("select {sql}")).await {
            if start.elapsed() > Duration::from_secs(5) {
                let rows = "select group_concat(kind || ' ' || key || ' ' || state || ' ' || error)
                    from job";
                let jobs: Option<String> = self.one(rows).await;
                let done = self.programs(|programs| programs.done.clone());
                panic!("never: {sql}\n{:#}\n{jobs:?}\n{done:?}", self.first().await);
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }

    async fn until_programs(&self, is_so: impl Fn(&Programs) -> bool) {
        let start = Instant::now();
        while !self.programs(|programs| is_so(programs)) {
            assert!(start.elapsed() < Duration::from_secs(5), "never: the programs");
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }

    async fn until_state(&self, state: &str) {
        let sql = format!("coalesce((select state = '{state}' from request), false)");
        self.until(&sql).await;
    }

    async fn until_reason(&self, reason: &str) {
        self.until(&format!("(select reason = '{reason}' from request)")).await;
    }

    async fn until_downloading(&self, letter: char) {
        let sql = format!(
            "exists (select 1 from download where state = 'active' and release_key = '{}')",
            hash(letter)
        );
        self.until(&sql).await;
    }

    /// Somebody else has a download, which is looked at.
    async fn a_look(&self) {
        let (kind, ends) = (WATCH.name, "state in ('queued', 'running')");
        let look = format!(
            "insert into job (kind, run_at, created_at) values ('{kind}', 0, 0)
             on conflict do update set run_at = 0"
        );
        self.change(&look).await;
        let is_over = format!("not exists (select 1 from job where kind = '{kind}' and {ends})");
        self.until(&is_over).await;
    }

    /// The torrents that the server keeps on its disk.
    fn torrents(&self) -> Vec<PathBuf> {
        let folder = fs::read_dir(self.server.dir.path().join("torrents"));
        folder.into_iter().flatten().map(|entry| entry.unwrap().path()).collect()
    }

    async fn until_no_torrent(&self) {
        let start = Instant::now();
        while !self.torrents().is_empty() {
            assert!(start.elapsed() < Duration::from_secs(5), "never: no torrent is left");
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }

    fn fetches(&self) -> usize {
        self.programs(|programs| programs.count("prowlarr file"))
    }

    /// How many downloads were ever started.
    fn adds(&self) -> usize {
        self.programs(|programs| programs.count("qbittorrent add") + programs.count("torbox add"))
    }

    /// At the end of a test. The database may hold secrets: it is not read.
    async fn no_secret_came_out(&self) {
        let jobs: Option<String> =
            self.one("select group_concat(payload || error || key) from job").await;
        self.said.lock().unwrap().push_str(&jobs.unwrap_or_default());
        let (_, all) = self.admin(Method::GET, "/jobs", Value::Null).await;
        assert!(all.is_object(), "{all}");
        let said = self.said.lock().unwrap();
        assert!(!said.contains(SECRET), "{said}");
        let log = String::from_utf8_lossy(&log().lock().unwrap()).into_owned();
        assert!(log.len() > 1000, "the log is not read");
        let line = log.lines().find(|line| line.contains(SECRET));
        assert!(line.is_none(), "{line:?}");
    }
}

// ----------------------------------------------------------- Whole life

#[tokio::test]
async fn a_wish_becomes_a_book_of_the_library() {
    let world = World::start(vec![known("Good one", 'a'), known("Bad one", 'b')]).await;
    let (status, body) =
        world.listener(Method::POST, "/requests", json!({ "asin": " b0salt0001 " })).await;
    assert_eq!(status, StatusCode::CREATED);
    let request = &body["request"];
    let (at, then) = (&request["created_at"], &request["updated_at"]);
    assert_eq!(
        body,
        json!({ "item": null, "request": {
            "id": 1, "asin": SALT, "title": "The Salt Road: A Novel", "author": "Ada Fields",
            "duration_ms": 90 * MINUTE, "cover_url": "https://img.example/1.jpg",
            "state": "searching", "reason": "", "word": "", "next_at": null, "item": null,
            "created_at": at, "updated_at": then, "progress": null } })
    );

    world.until_state("downloading").await;
    assert_eq!(world.programs(|programs| programs.queries.clone()), ["the salt road ada fields"]);
    world.programs(|programs| programs.row(&hash('a'))["progress"] = json!(0.25));
    world.until("exists (select 1 from download where progress = 250)").await;
    let (_, mine) = world.listener(Method::GET, "/requests", Value::Null).await;
    assert_eq!(
        (&mine["items"][0]["progress"], &mine["items"][0]["reason"]),
        (&json!(250), &json!(""))
    );
    let first = world.first().await;
    assert_eq!(first["people"][0]["name"], "listener");
    let download = &first["download"];
    assert_eq!(
        *download,
        json!({ "program": "qbittorrent", "title": "Good one", "indexer": "Harbour",
            "private": false, "size": 4000, "folder": format!("/downloads/chapiton/{}", hash('a')),
            "moved_at": download["moved_at"] })
    );

    world.programs(|programs| programs.finish('a'));
    world.until_state("done").await;
    let (_, mine) = world.listener(Method::GET, "/requests", Value::Null).await;
    let item = mine["items"][0]["item"].as_i64().unwrap();
    assert_eq!(world.one::<i64>("select id from item").await, item);
    // It goes on serving others, and nothing about it is asked any more.
    world.until("not exists (select 1 from job where state in ('queued', 'running'))").await;
    assert_eq!(
        world.programs(|programs| programs.done.clone()),
        [format!("qbittorrent add {}", hash('a'))]
    );
    let own = world.media.path().join("torrents/chapiton").join(hash('a'));
    assert_eq!(fs::read_to_string(own.join("Salt/2.mp3")).unwrap(), "another sound");
    // The links are not kept longer than that.
    assert_eq!(world.one::<i64>("select count(*) from found_release").await, 0);

    // The answer is the book from now on, for everybody.
    let (status, body) =
        world.admin(Method::POST, "/requests", json!({ "asin": SALT_AGAIN })).await;
    assert_eq!((status, body), (StatusCode::OK, json!({ "item": item, "request": null })));
    assert_eq!(world.adds(), 1);
    world.no_secret_came_out().await;
}

/// Silence, one byte for each second, that names this book.
fn silence(album: &str, minutes: usize) -> Vec<u8> {
    let chunk = |name: &[u8], content: &[u8]| {
        let end = vec![0; content.len() % 2];
        [name, &(content.len() as u32).to_le_bytes(), content, &end].concat()
    };
    let size = |size: usize| [0, 0, (size >> 7) as u8, (size & 127) as u8];
    let frame = [b"TALB", &size(album.len() + 1)[..], &[0, 0, 3], album.as_bytes()].concat();
    let tags = [b"ID3\x04\0\0", &size(frame.len())[..], &frame].concat();
    let content = [
        b"WAVE",
        &chunk(b"fmt ", b"\x01\0\x01\0\x01\0\0\0\x01\0\0\0\x01\0\x08\0")[..],
        &chunk(b"data", &vec![0x80; minutes * 60]),
        &chunk(b"id3 ", &tags),
    ];
    chunk(b"RIFF", &content.concat())
}

/// A release as people name them, with one real file.
fn real(title: &'static str, letter: char, album: &str, minutes: usize) -> Known {
    let files = vec![("Book/1.wav", silence(album, minutes)), ("Book/read me.txt", vec![b'a'])];
    Known { files, ..known(title, letter) }
}

const SALT_ROAD: &str = "Ada Fields - The Salt Road [M4B 64kbps]";

/// Nothing of Chapiton is replaced here: the real choice, the real check of the
/// files, and the real library.
async fn with_real_parts(releases: Vec<Known>) -> World {
    let world = World::asleep(&["prowlarr", "qbittorrent"], releases).await;
    world.programs(|programs| programs.sites.push((3, FRENCH_SITE)));
    world.wake_up_with(Rules { look: LOOK, ..Rules::default() });
    world
}

/// The book is there and plays, and what qBittorrent has is as it was.
async fn is_in_the_library(world: &World, letter: char, expected: Value) {
    world.until_state("done").await;
    let path = format!("/items/{}", world.first().await["item"]);
    let (status, book) = world.listener(Method::GET, &path, Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    for (name, value) in expected.as_object().unwrap() {
        assert_eq!(&book[name], value, "{name} of {book}");
    }
    assert_eq!(world.one::<i64>("select count(*) from item").await, 1);
    let (disk, files) = world.programs(|all| (all.disk.clone(), all.files(&hash(letter))));
    for (path, content) in files {
        let shared = disk.join("chapiton").join(hash(letter)).join(path);
        assert_eq!(fs::read(shared).unwrap(), content);
    }
}

#[tokio::test]
async fn the_real_parts_work_together() {
    let other = "Ada Fields - The Salt Road 2 - Low Tide [M4B 64kbps]";
    let releases =
        vec![real(other, 'a', "Low Tide", 90), real(SALT_ROAD, 'b', "The Salt Road", 90)];
    let world = with_real_parts(releases).await;
    world.ask(SALT).await;
    world.until_downloading('b').await;
    world.programs(|programs| programs.finish('b'));
    let book = json!({ "asin": SALT, "title": "The Salt Road: A Novel",
        "duration_ms": 90 * MINUTE });
    is_in_the_library(&world, 'b', book).await;
    assert_eq!(world.adds(), 1);
    world.no_secret_came_out().await;
}

#[tokio::test]
async fn a_title_that_says_no_language_is_french_on_a_french_site() {
    // Prowlarr says "en-US" for the first site, and nothing more is known there.
    let title = "Zoé Durand - Atlas [M4B 64kbps]";
    let mut french = real(title, 'b', "Atlas", 90);
    french.indexer = 3;
    let world = with_real_parts(vec![real(title, 'a', "Atlas", 90), french]).await;
    world.ask(ATLAS).await;
    world.until_downloading('b').await;
    world.programs(|programs| programs.finish('b'));
    let book = json!({ "asin": ATLAS, "title": "Atlas", "language": "fr" });
    is_in_the_library(&world, 'b', book).await;
    assert_eq!(world.adds(), 1);
}

/// All the volumes at once are a choice only when nothing better is there. What
/// was refused is not there.
#[tokio::test]
async fn a_refused_release_does_not_hide_the_last_choice() {
    let one = real("Ada Fields - Low Lantern [M4B 64kbps]", 'a', "Low Lantern", 90);
    let all = real("Ada Fields - The Tides, books 1-5 [M4B 64kbps]", 'b', "The Tides", 90);
    let world = with_real_parts(vec![one, all]).await;
    let id = world.ask(TIDES).await;
    world.until_downloading('a').await;
    let verdicts = async || {
        let path = format!("/requests/{id}/releases");
        let (_, found) = world.admin(Method::GET, &path, Value::Null).await;
        let one =
            |one: &Value| (one["key"].clone(), one["verdict"].clone(), one["refused"].clone());
        found["releases"].as_array().unwrap().iter().map(one).collect::<Vec<_>>()
    };
    let (a, b) = (json!(hash('a')), json!(hash('b')));
    let (good, doubtful, wrong) = (json!("good"), json!("doubtful"), json!("wrong"));
    let expected =
        [(a.clone(), good.clone(), Value::Null), (b.clone(), wrong.clone(), Value::Null)];
    assert_eq!(verdicts().await, expected);
    world.post(&format!("/requests/{id}/next"), world.seen().await).await;
    world.until_reason("doubtful").await;
    // The refused one is still in the list: a person may take it all the same.
    let hidden = |reason: &str| {
        [(b.clone(), doubtful.clone(), Value::Null), (a.clone(), good.clone(), json!(reason))]
    };
    assert_eq!(verdicts().await, hidden("administrator"));

    // The same for one that could not be fetched, but only for a week.
    world.change("update refused_release set reason = 'failed'").await;
    world.post(&format!("/requests/{id}/retry"), Value::Null).await;
    world.until_reason("doubtful").await;
    assert_eq!(verdicts().await, hidden("failed"));
    world.change("update refused_release set created_at = created_at - 604900000").await;
    world.post(&format!("/requests/{id}/retry"), Value::Null).await;
    world.until_downloading('a').await;
    let verdicts: Vec<_> = verdicts().await.into_iter().map(|one| (one.0, one.1)).collect();
    assert_eq!(verdicts, [(a, good), (b, wrong)]);
}

#[tokio::test]
async fn an_administrator_answers_a_real_doubt() {
    // Half of the book is missing, or it is a shorter recording.
    for is_the_book in [true, false] {
        let album = "The Salt Road: A Novel";
        let releases = vec![real(SALT_ROAD, 'a', album, 45), real(SALT_ROAD, 'b', album, 90)];
        let world = with_real_parts(releases).await;
        let id = world.ask(SALT).await;
        world.until_downloading('a').await;
        world.programs(|programs| programs.finish('a'));
        world.until_reason("to_check").await;
        assert_eq!(world.first().await["detail"], json!({ "reason": "too_short" }));
        assert_eq!(world.one::<i64>("select count(*) from item").await, 0);
        let answer = if is_the_book { "confirm" } else { "next" };
        world.post(&format!("/requests/{id}/{answer}"), world.seen().await).await;
        if is_the_book {
            let book = json!({ "asin": SALT, "duration_ms": 45 * MINUTE });
            is_in_the_library(&world, 'a', book).await;
            assert_eq!(world.adds(), 1);
        } else {
            world.until_downloading('b').await;
            world.programs(|programs| programs.finish('b'));
            let book = json!({ "asin": SALT, "duration_ms": 90 * MINUTE });
            is_in_the_library(&world, 'b', book).await;
            assert_eq!(world.programs(|programs| programs.count("qbittorrent delete")), 0);
        }
    }
}

#[tokio::test]
async fn torbox_gives_its_files_and_keeps_nothing() {
    let world = World::with(&ALL_PROGRAMS, vec![known("Good one", 'a')]).await;
    world.ask(SALT).await;
    world.until_state("downloading").await;
    world.programs(|programs| programs.finish_item(50));
    world.until_state("done").await;
    world.until("not exists (select 1 from download)").await;
    let done = world.programs(|programs| programs.done.clone());
    assert_eq!(done, [format!("torbox add {}", hash('a')), "torbox delete 50".to_owned()]);
    let folder = world.server.dir.path().join("downloads");
    assert_eq!(fs::read_dir(folder).unwrap().count(), 0, "the disk of the server has it once");
    let book = world.media.path().join("books/The Salt Road: A Novel 0.mp3");
    assert_eq!(fs::read_to_string(book).unwrap(), "a sound");
    world.no_secret_came_out().await;
}

#[tokio::test]
async fn a_torrent_that_the_person_has_in_torbox_stays_theirs() {
    let world = World::with(&ALL_PROGRAMS, vec![known("Good one", 'a')]).await;
    world.programs(|programs| {
        programs.items.push(json!({ "id": 9, "download_type": "torrent", "hash": hash('a'),
            "tags": ["mine"], "created_at": "2025-01-01T00:00:00Z", "progress": 0.0,
            "download_state": "downloading", "size": 700, "eta": 30.0, "cached": false }));
        programs.finish_item(9);
    });
    world.ask(SALT).await;
    world.until_state("done").await;
    world.until("not exists (select 1 from download)").await;
    world.programs(|programs| assert_eq!(programs.item(9)["tags"], json!(["mine"])));
}

// ------------------------------------------------------------- Trackers

fn may_have_private(programs: &[&str]) -> Value {
    json!({ "programs": programs, "private_to_torbox": true })
}

/// What an administrator reads if TorBox may not have it because of these trackers.
fn held_by(trackers: &[&str]) -> Value {
    json!({ "service": "torbox", "problem": "private_torrent", "trackers": trackers })
}

#[tokio::test]
async fn a_private_torrent_goes_to_torbox_only_if_an_administrator_said_so() {
    let mut private = known("Good one", 'a');
    private.indexer = 2;
    let mut public = private.clone();
    public.indexer = 1;
    // The same torrent on a public site too: it is still a private one.
    let world = World::with(&ALL_PROGRAMS, vec![public, private]).await;
    world.ask(SALT).await;
    world.until_state("downloading").await;
    let download = &world.first().await["download"];
    assert_eq!((&download["program"], &download["private"]), (&json!("qbittorrent"), &json!(true)));
    assert_eq!(world.programs(|programs| programs.count("torbox add")), 0);
    world.no_secret_came_out().await;
}

#[tokio::test]
async fn a_private_torrent_of_a_public_site_is_private() {
    let world = World::with(&ALL_PROGRAMS, vec![as_file("Good one")]).await;
    world.ask(SALT).await;
    world.until_state("downloading").await;
    assert_eq!(world.first().await["download"]["program"], "qbittorrent");
    assert_eq!(world.programs(|programs| programs.count("torbox add")), 0);
    world.no_secret_came_out().await;

    // Only its file tells it, and one fetch is enough to know it.
    let world = World::with(&["prowlarr", "torbox"], vec![as_file("Good one")]).await;
    world.ask(SALT).await;
    for searches in 1..=5 {
        world.until(&format!("(select searches = {searches} from request)")).await;
        assert_eq!(world.first().await["detail"], held_by(&["Harbour"]));
        world.change("update request set looked_at = 0").await;
        world.next_job().await;
    }
    assert_eq!(world.programs(|programs| programs.count("prowlarr file")), 1);
    assert_eq!(world.adds(), 0);
}

#[tokio::test]
async fn the_rule_of_a_tracker_is_for_this_tracker() {
    let mut private = known("Good one", 'a');
    private.indexer = 2;
    let world = World::with(&["prowlarr", "torbox"], vec![private]).await;
    assert_eq!(
        world.trackers().await,
        json!([
            { "id": 1, "name": "Harbour", "private": false, "enabled": true, "chosen": false,
              "programs": ["torbox", "qbittorrent"], "private_to_torbox": false,
              "gone": false, "same_number": null },
            { "id": 2, "name": "Quiet Pier", "private": true, "enabled": true, "chosen": false,
              "programs": ["qbittorrent"], "private_to_torbox": false,
              "gone": false, "same_number": null },
        ])
    );
    world.ask(SALT).await;
    world.until_reason("service").await;
    let detail = &world.first().await["detail"];
    assert_eq!(*detail, json!({ "service": "qbittorrent", "problem": "not_set" }));

    // TorBox alone, but not for what is private.
    let done = StatusCode::NO_CONTENT;
    assert_eq!(world.rule("Quiet Pier", json!({ "programs": ["torbox"] })).await, done);
    // Allowed for another tracker.
    let all = may_have_private(&["torbox"]);
    assert_eq!(world.rule("Harbour", all.clone()).await, done);
    world.next_job().await;
    world.until("(select detail like '%private_torrent%' from request)").await;
    assert_eq!(world.adds(), 0);

    // Allowed for number 2, which has another name now.
    assert_eq!(world.rule("Quiet Pier", all.clone()).await, done);
    world.programs(|programs| programs.sites[1].1 = "Other Pier");
    world.next_job().await;
    world.until("(select detail like '%not_set%' from request)").await;
    assert_eq!(world.adds(), 0);
    assert_eq!(world.one::<i64>("select count(*) from refused_release").await, 0);

    // An administrator says it again for this name. What they said for the old one stands.
    assert_eq!(world.rule("Other Pier", all.clone()).await, done);
    world.next_job().await;
    world.until_downloading('a').await;
    assert_eq!(world.one::<i64>("select count(distinct indexer) from found_release").await, 1);
    assert_eq!(world.programs(|programs| programs.count("torbox add")), 1);

    // It can be taken back while Prowlarr is down, and never written wrongly.
    world.programs(|programs| programs.down.push("prowlarr"));
    assert_eq!(world.rule("Other Pier", all.clone()).await, StatusCode::BAD_GATEWAY);
    // It may be the new name of one that was allowed.
    assert_eq!(world.rule("Far Quay", Value::Null).await, StatusCode::BAD_GATEWAY);
    assert_eq!(world.rule("Other Pier", Value::Null).await, done);
    world.programs(|programs| programs.down.clear());
    let trackers = world.trackers().await;
    let shown = |at: usize| {
        let one = &trackers[at];
        json!([one["name"], one["gone"], one["chosen"], one["private_to_torbox"]])
    };
    assert_eq!(shown(0), json!(["Harbour", false, true, true]));
    assert_eq!(shown(1), json!(["Other Pier", false, false, false]));
    assert_eq!(shown(2), json!(["Quiet Pier", true, true, false]));
    assert_eq!(trackers[2]["same_number"], "Other Pier");
    let wrong = StatusCode::BAD_REQUEST;
    for (name, rule, expected) in [
        ("Far Quay", all, StatusCode::NOT_FOUND),
        ("Far Quay", Value::Null, StatusCode::NOT_FOUND),
        ("Harbour", json!({ "programs": [] }), wrong),
        ("Harbour", json!({ "programs": ["torbox", "torbox"] }), wrong),
    ] {
        assert_eq!(world.rule(name, rule.clone()).await, expected, "{name} {rule}");
    }
    assert!(world.rule("Harbour", json!({ "programs": ["other"] })).await.is_client_error());
}

/// It was renamed, and the administrator says no for the name that they see.
#[tokio::test]
async fn a_no_counts_for_the_old_name_of_a_site_too() {
    let no = json!({ "programs": ["torbox"] });
    for (has_moved, rule) in [(false, Value::Null), (false, no.clone()), (true, no)] {
        let sites = [(1, "Harbour"), (2, "Quiet Pier")];
        let world = World::without_a_program(on_sites(&[2]), &sites).await;
        world.allow_private(2).await;
        if has_moved {
            world.programs(|programs| programs.sites[1].0 = 6);
            world.search_again(&[1]).await;
        }
        world.programs(|programs| programs.sites[1].1 = "Old Pier");
        assert_eq!(world.rule("Old Pier", rule).await, StatusCode::NO_CONTENT);
        world.set("torbox").await;
        world.search_again(&[1]).await;
        world.next_job().await;
        world.live(1).await;
        assert_eq!(world.adds(), 0, "{has_moved}");
        assert_eq!(world.first().await["detail"], held_by(&["Quiet Pier"]), "{has_moved}");
        world.stop().await;
    }
}

/// An older version kept one for each number of a name.
#[tokio::test]
async fn of_several_rules_for_one_name_each_must_say_yes() {
    let world = World::with(&["prowlarr", "torbox"], on_sites(&[2])).await;
    for answers in [[true, false], [false, true]] {
        let rule = |(id, yes)| json!({ "id": id, "name": "Quiet Pier", "programs": ["torbox"], "private_to_torbox": yes });
        let rules: Vec<_> = [2, 7].into_iter().zip(answers).map(rule).collect();
        let sql = format!(
            "insert or replace into setting values ('requests.trackers', '{}')",
            json!(rules)
        );
        world.change(&sql).await;
        assert_eq!(world.trackers().await[1]["private_to_torbox"], false);
        if world.one::<i64>("select count(*) from request").await == 0 {
            world.ask(SALT).await;
        }
        world.next_job().await;
        world.live(1).await;
        assert_eq!(world.first().await["detail"], held_by(&["Quiet Pier"]), "{answers:?}");
        assert_eq!(world.adds(), 0, "{answers:?}");
    }
    world.allow_private(2).await;
    world.next_job().await;
    world.until_downloading('a').await;
}

/// There is only TorBox, and nobody would ever know why the book does not come.
#[tokio::test]
async fn an_administrator_can_allow_a_site_that_is_gone() {
    const GONE: &str = "\u{ce}le / Quai 9?";
    let world = World::without_a_program(on_sites(&[2]), &[(1, "Harbour"), (2, GONE)]).await;
    world.programs(|programs| programs.sites[1] = (4, "Deep Dock"));
    world.set("torbox").await;
    world.search_again(&[1]).await;
    world.live(1).await;
    assert_eq!(world.adds(), 0);
    let first = world.first().await;
    assert_eq!((&first["reason"], &first["detail"]), (&json!("service"), &held_by(&[GONE])));

    // Whoever asked reads that a program is missing, and nothing of a tracker.
    world.said.lock().unwrap().clear();
    for path in ["/requests", "/requests/asked?asins=B0SALT0001"] {
        assert_eq!(world.listener(Method::GET, path, Value::Null).await.0, StatusCode::OK);
    }
    world.ask(SALT).await;
    let said = world.said.lock().unwrap().clone();
    assert!(said.contains("\"service\""), "{said}");
    for secret in ["Quai", "Harbour", "tracker", "private"] {
        assert!(!said.contains(secret), "{secret} {said}");
    }

    let gone = |chosen, same_number| {
        let programs = if chosen { "torbox" } else { "qbittorrent" };
        json!({ "id": 2, "name": GONE, "private": true, "enabled": false, "chosen": chosen,
            "programs": [programs], "private_to_torbox": chosen, "gone": true, "same_number": same_number })
    };
    assert_eq!(world.trackers().await[2], gone(false, Value::Null));
    world.programs(|programs| programs.sites.push((2, "Old Pier")));
    assert_eq!(world.trackers().await[3], gone(false, json!("Old Pier")));
    let yes = may_have_private(&["torbox"]);
    assert_eq!(world.rule(GONE, yes).await, StatusCode::NO_CONTENT);
    assert_eq!(world.trackers().await[3], gone(true, json!("Old Pier")));
    world.next_job().await;
    world.until_downloading('a').await;
    assert_eq!(world.programs(|programs| programs.count("torbox add")), 1);

    assert_eq!(world.rule(GONE, Value::Null).await, StatusCode::NO_CONTENT);
    assert_eq!(world.trackers().await[3], gone(false, json!("Old Pier")));
}

/// Prowlarr was just installed again: it has no site yet.
#[tokio::test]
async fn an_empty_prowlarr_erases_nothing() {
    let sites = [(1, "Harbour"), (3, "Lighthouse")];
    let world = World::without_a_program(on_sites(&[1, 3]), &sites).await;
    world.programs(|programs| programs.sites.clear());
    world.search_again(&[]).await;
    // Harbour is private when it is back, and says nothing.
    world.programs(|programs| {
        programs.sites = sites.to_vec();
        programs.is_private_now = true;
        programs.silent = vec![1];
    });
    world.set("torbox").await;
    world.search_again(&[3]).await;
    world.next_job().await;
    world.live(1).await;
    assert_eq!(world.adds(), 0);
    assert_eq!(world.first().await["detail"], held_by(&["Harbour"]));

    // Once private stays private.
    world.programs(|programs| programs.is_private_now = false);
    world.next_job().await;
    world.live(1).await;
    assert_eq!(world.adds(), 0);
}

/// Prowlarr was installed again, and another site has the number.
#[tokio::test]
async fn a_no_for_another_site_takes_nothing_back() {
    let world = World::asleep(&["prowlarr", "torbox"], Vec::new()).await;
    world.programs(|programs| programs.sites = vec![(2, "Quiet Pier")]);
    world.allow_private(2).await;
    world.programs(|programs| programs.sites = vec![(6, "Quiet Pier"), (2, "Deep Dock")]);
    let no = json!({ "programs": ["torbox"] });
    assert_eq!(world.rule("Deep Dock", no).await, StatusCode::NO_CONTENT);
    assert_eq!(world.trackers().await[0]["private_to_torbox"], true);

    // Nobody knows that it is private.
    world.programs(|programs| programs.sites.clear());
    let trackers = world.trackers().await;
    assert_eq!(
        (&trackers[1]["name"], &trackers[1]["private"]),
        (&json!("Quiet Pier"), &json!(false))
    );
}

/// A tracker counts each fetch, even of what nobody may use.
#[tokio::test]
async fn a_private_torrent_that_no_program_may_have_is_not_fetched() {
    let mut private = known("Good one", 'a');
    INFO_HASH.clone_into(&mut private.hash);
    private.indexer = 2;
    let world = World::with(&["prowlarr", "torbox"], vec![private]).await;
    let rule = json!({ "programs": ["qbittorrent", "torbox"] });
    world.rule("Quiet Pier", rule).await;
    world.ask(SALT).await;
    for searches in 1..=5 {
        world.until(&format!("(select searches = {searches} from request)")).await;
        assert_eq!(world.first().await["detail"], held_by(&["Quiet Pier"]));
        world.next_job().await;
    }
    assert_eq!(world.programs(|programs| programs.count("prowlarr file")), 0);

    // qBittorrent is there now.
    world.set("qbittorrent").await;
    world.next_job().await;
    world.until_state("downloading").await;
    assert_eq!(world.first().await["download"]["program"], "qbittorrent");
    assert_eq!(world.programs(|programs| programs.count("prowlarr file")), 1);
    world.no_secret_came_out().await;
}

/// A release that has no magnet: Prowlarr fetches a file for it.
fn as_file(title: &'static str) -> Known {
    Known { hash: INFO_HASH.to_owned(), ..known(title, 'a') }
}

/// A tracker punishes the person whose account fetches the same one all day.
#[tokio::test]
async fn a_torrent_is_fetched_once_for_all_its_attempts() {
    for (program, indexer) in [("qbittorrent", 2), ("torbox", 1)] {
        let release = Known { indexer, ..as_file("Good one") };
        let world = World::with(&["prowlarr", program], vec![release]).await;
        let name = world.programs(|programs| programs.name(indexer));
        world.rule(name, may_have_private(&[program])).await;
        let fetches = || world.programs(|programs| programs.count("prowlarr file"));
        world.programs(|programs| programs.down.push(program));
        world.ask(SALT).await;
        // It looked dead long ago, and gets another chance.
        world.until("exists (select 1 from found_release)").await;
        let again = "select asin, found_release.release_key, 'failed', 0
             from found_release join request on request.id = request_id";
        world.change(&format!("insert into refused_release {again}")).await;
        for failures in 1..=20 {
            world.until(&format!("(select failures = {failures} from request)")).await;
            if failures == 10 {
                // Nobody would have taken it.
                assert_eq!((fetches(), world.torrents().len()), (0, 0), "{program}");
                world.programs(|programs| programs.down = vec!["full"]);
            }
            world.a_look().await;
            // Six hours later. A tracker counts the searches too.
            world.change("update request set looked_at = 0").await;
            world.next_job().await;
        }
        world.until("(select failures = 21 from request)").await;
        let detail = &world.first().await["detail"];
        assert_eq!(*detail, json!({ "service": program, "problem": "busy" }));
        assert_eq!(fetches(), 1, "{program}");
        assert_eq!(world.programs(|programs| programs.queries.len()), 1, "{program}");

        // It opens the account of the person on the tracker.
        let secret = b"https://t.example/hush/a/b/c";
        let holds =
            |path: &Path| fs::read(path).unwrap().windows(secret.len()).any(|part| part == secret);
        let kept = world.torrents();
        assert_eq!(kept.len(), 1);
        assert!(holds(&kept[0]));
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(&kept[0]), mode(kept[0].parent().unwrap())), (0o600, 0o700));
        let backup = world.back_up().await;
        assert!(!holds(&world.server.dir.path().join("backups").join(backup)));

        world.programs(|programs| programs.down.clear());
        world.next_job().await;
        world.until_state("downloading").await;
        world.until_no_torrent().await;
        assert_eq!((fetches(), world.adds()), (1, 1), "{program}");
        world.no_secret_came_out().await;
    }
}

#[tokio::test]
async fn a_torrent_is_kept_while_a_person_has_something_to_do() {
    let world = World::start(vec![as_file("Good one")]).await;
    world.programs(|programs| programs.down.push("full"));
    let id = world.ask(SALT).await;
    world.until("(select failures = 1 from request)").await;
    let folder: String = world.one("select path from library_folder").await;
    world.change("delete from library_folder").await;
    world.next_job().await;
    world.until_reason("no_folder").await;
    world.a_look().await;
    world.change(&format!("insert into library_folder values (7, 1, '{folder}')")).await;
    world.programs(|programs| programs.down.clear());
    world.post(&format!("/requests/{id}/retry"), Value::Null).await;
    world.until_state("downloading").await;
    assert_eq!(world.programs(|programs| programs.count("prowlarr file")), 1);
}

/// The disk may have kept half of it, or something else.
#[tokio::test]
async fn a_kept_torrent_that_is_damaged_is_fetched_again() {
    let other = format!("d4:infod{}ee", INFO.replace("i5e", "i6e"));
    for content in ["d8:announce28:https://t.exam", &other] {
        let world = World::start(vec![as_file("Good one")]).await;
        world.programs(|programs| programs.down.push("full"));
        world.ask(SALT).await;
        world.until("(select failures = 1 from request)").await;
        fs::write(&world.torrents()[0], content).unwrap();
        world.programs(|programs| programs.down.clear());
        world.next_job().await;
        world.until_state("downloading").await;
        assert_eq!(world.fetches(), 2, "{content}");
    }
}

/// The server stopped while it wrote one.
#[tokio::test]
async fn half_a_torrent_is_never_there() {
    let world = World::start(vec![as_file("Good one")]).await;
    world.programs(|programs| programs.down.push("full"));
    world.ask(SALT).await;
    world.until("(select failures = 1 from request)").await;
    let kept = world.torrents().remove(0);
    fs::rename(&kept, kept.with_extension("part")).unwrap();
    fs::write(kept.with_file_name(format!("{}.part", hash('c'))), "d8:").unwrap();
    world.next_job().await;
    world.until("(select failures = 2 from request)").await;
    assert_eq!(world.fetches(), 2);
    world.a_look().await;
    assert_eq!(world.torrents(), [kept]);
}

#[tokio::test]
async fn the_torrent_of_what_is_given_up_does_not_stay() {
    for end in ["refused", "taken back", "by hand", "dead", "restored"] {
        let mut world = World::start(vec![as_file("Good 1"), known("Good 2", 'b')]).await;
        let backup = world.back_up().await;
        world.programs(|programs| programs.down.push("full"));
        let id = world.ask(SALT).await;
        world.until("(select failures = 1 from request)").await;
        assert_eq!(world.torrents().len(), 1, "{end}");
        match end {
            "refused" => world.post(&format!("/requests/{id}/refuse"), json!({})).await,
            "taken back" => {
                world.take_back(id).await;
                // The look that saw it leave has ended.
                let next =
                    format!("select 1 from job where kind = '{}' and state = 'queued'", WATCH.name);
                world
                    .until(&format!(
                        "exists ({next}) and (select doubt_at is not null from download)"
                    ))
                    .await;
                assert_eq!(world.torrents().len(), 1, "somebody may want it again");
                world.an_hour_passes().await;
            }
            "by hand" => {
                by_hand(&world).await;
                world.next_job().await;
            }
            "dead" => {
                world.programs(|programs| programs.down = vec!["qbittorrent add"]);
                for failures in 1..=5 {
                    world.until(&format!("(select failures = {failures} from request)")).await;
                    world.next_job().await;
                }
                world.until("exists (select 1 from refused_release)").await;
            }
            _ => world.restore(&backup).await,
        }
        world.until_no_torrent().await;
        assert_eq!(world.programs(|programs| programs.count("prowlarr file")), 1, "{end}");
    }

    // No program was ever asked for it.
    for end in ["refused", "gone from its site", "private by now"] {
        let world = World::with(&["prowlarr", "torbox"], vec![as_file("Good one")]).await;
        let id = world.ask(SALT).await;
        world.until("(select searches = 1 from request)").await;
        assert_eq!(world.torrents().len(), 1, "{end}");
        if end == "refused" {
            world.post(&format!("/requests/{id}/refuse"), json!({})).await;
        } else {
            world.programs(|programs| match end {
                "private by now" => programs.is_private_now = true,
                _ => programs.releases.clear(),
            });
            world.change("update request set looked_at = 0").await;
            world.next_job().await;
        }
        world.until_no_torrent().await;
    }
}

#[tokio::test]
async fn a_file_of_somebody_else_among_the_torrents_stays() {
    let world = World::with(&["prowlarr", "torbox"], vec![as_file("Good one")]).await;
    let id = world.ask(SALT).await;
    world.until("(select searches = 1 from request)").await;
    let theirs = world.torrents()[0].with_file_name("letter.torrent");
    fs::write(&theirs, "dear").unwrap();
    world.post(&format!("/requests/{id}/refuse"), json!({})).await;
    let looks = format!("select 1 from job where kind = '{}'", WATCH.name);
    world.until(&format!("not exists ({looks} and state in ('queued', 'running'))")).await;
    assert_eq!(world.torrents(), [theirs]);
}

#[tokio::test]
async fn a_torrent_that_cannot_be_removed_holds_no_other_back() {
    let world = World::with(&["prowlarr", "torbox"], vec![as_file("Good one")]).await;
    let id = world.ask(SALT).await;
    world.until("(select searches = 1 from request)").await;
    let kept = world.torrents().remove(0);
    // A folder is not removed like a file. One of these comes before it, whatever
    // the order of the disk.
    let folders = ('0'..='9').chain('a'..='f').map(|letter| kept.with_file_name(hash(letter)));
    folders.for_each(|folder| fs::create_dir(folder).unwrap());
    world.post(&format!("/requests/{id}/refuse"), json!({})).await;
    world.live(1).await;
    assert!(!kept.exists());
    assert_eq!(world.torrents().len(), 16);
}

/// Prowlarr takes a minute to say its sites, or as long as whoever chose its address wants.
#[tokio::test]
async fn a_permission_is_not_given_by_who_lost_their_rights_meanwhile() {
    let world = World::asleep(&["prowlarr", "torbox"], Vec::new()).await;
    world.programs(|programs| programs.held = "/api/v1/indexer");
    let lose = async {
        world.until_programs(|programs| programs.is_waiting).await;
        world.change("update user set role = 'listener' where id = 1").await;
        world.programs(|programs| programs.held = "");
    };
    let rule = world.rule("Quiet Pier", may_have_private(&["torbox"]));
    assert_eq!(tokio::join!(rule, lose).0, StatusCode::FORBIDDEN);
    world.change("update user set role = 'admin' where id = 1").await;
    assert_eq!(world.trackers().await[1]["private_to_torbox"], false);
}

/// Prowlarr may take a minute to give a torrent. What an administrator takes back
/// meanwhile does not count any more.
#[tokio::test]
async fn a_permission_that_is_withdrawn_meanwhile_is_not_used() {
    let mut private = known("Good one", 'a');
    INFO_HASH.clone_into(&mut private.hash);
    let world = World::with(&["prowlarr", "torbox"], vec![private]).await;
    world.allow_private(1).await;
    world.programs(|programs| programs.held = "/1/download");
    world.ask(SALT).await;
    world.until_programs(|programs| programs.count("prowlarr file") > 0).await;
    world.forbid_private(1).await;
    world.programs(|programs| programs.held = "");
    world.until("(select detail like '%private_torrent%' from request)").await;
    assert_eq!(world.adds(), 0);

    // Or while the program before TorBox takes its time to say no.
    let mut private = known("Good one", 'a');
    private.indexer = 2;
    let world = World::with(&ALL_PROGRAMS, vec![private]).await;
    world.rule("Quiet Pier", may_have_private(&["qbittorrent", "torbox"])).await;
    world.programs(|programs| {
        let theirs = json!({ "hash": hash('a'), "category": "films", "state": "stalledUP",
            "progress": 1.0, "size": 4000, "eta": 90, "save_path": "/downloads" });
        programs.torrents.push(theirs);
        programs.held = "torrents/info";
    });
    world.ask(SALT).await;
    world.until("exists (select 1 from download where program = 'qbittorrent')").await;
    world.forbid_private(2).await;
    world.programs(|programs| programs.held = "");
    world.until_reason("nothing").await;
    assert_eq!(world.adds(), 0);
}

/// The site may have become private since the search, and its magnets never say it.
#[tokio::test]
async fn a_site_that_is_not_public_any_more_sends_nothing_to_torbox() {
    let private = held_by(&["Harbour"]);
    let away = json!({ "service": "prowlarr", "problem": "failed" });
    for (case, reason, detail, tries) in [
        ("private", "service", &private, 1),
        ("away", "service", &away, 3),
        // The search says it.
        ("gone", "nothing", &Value::Null, 3),
    ] {
        let world = World::with(&["prowlarr", "torbox"], vec![known("Good one", 'a')]).await;
        world.programs(|programs| programs.down.push("torbox"));
        world.ask(SALT).await;
        world.until("(select failures = 1 from request)").await;
        world.programs(|programs| {
            programs.down.clear();
            match case {
                "private" => programs.is_private_now = true,
                "away" => programs.down.push("prowlarr"),
                _ => programs.sites.clear(),
            }
        });
        for _ in 0..tries {
            world.next_job().await;
            world.live(1).await;
            let first = world.first().await;
            assert_eq!((&first["reason"], &first["detail"]), (&json!(reason), detail), "{case}");
            assert_eq!(world.adds(), 0, "{case}");
        }
        world.programs(|programs| {
            programs.down.clear();
            if case == "gone" {
                programs.sites = vec![(1, "Harbour")];
            }
        });
        world.next_job().await;
        if case == "private" {
            // The search knows it by now.
            world.live(12 * HOUR).await;
            assert_eq!(world.adds(), 0);
        } else {
            world.until_state("downloading").await;
            assert_eq!(world.adds(), 1, "{case}");
        }
        world.no_secret_came_out().await;
    }

    // Another program may have it at once.
    let world = World::with(&ALL_PROGRAMS, vec![known("Good one", 'a')]).await;
    world.programs(|programs| programs.held = "/api/v1/search");
    world.ask(SALT).await;
    world.until_programs(|programs| programs.is_waiting).await;
    world.programs(|programs| {
        programs.is_private_now = true;
        programs.held = "";
    });
    world.until_state("downloading").await;
    let done = world.programs(|programs| programs.done.clone());
    assert_eq!(done, [format!("qbittorrent add {}", hash('a'))]);
}

/// TorBox has no place, and meanwhile an administrator takes the site out of Prowlarr,
/// or adds it again with another number. The request does not wait for the old one.
#[tokio::test]
async fn a_site_that_is_gone_holds_no_book_back() {
    for (case, key) in [("another number", hash('a')), ("another site", hash('b'))] {
        let world = World::with(&["prowlarr", "torbox"], vec![known("Good one", 'a')]).await;
        world.programs(|programs| programs.down.push("full"));
        world.ask(SALT).await;
        world.until_reason("service").await;
        world.programs(|programs| {
            programs.sites = vec![(3, "Harbour")];
            programs.releases = vec![Known { indexer: 3, hash: key, ..known("Good one", 'a') }];
            programs.down.clear();
        });
        world.live(DAY).await;
        let done = world.programs(|programs| programs.done.clone());
        assert_eq!(done.len(), 1, "{case} {}", world.first().await);
    }
}

/// The same torrent. The last ones have the most seeders.
fn on_sites(sites: &[i64]) -> Vec<Known> {
    let on =
        |(seeders, site): (i64, &i64)| Known { indexer: *site, seeders, ..known("Good one", 'a') };
    (1..).zip(sites).map(on).collect()
}

/// Numbers 2 and 4 are private, and only 4 may give its torrents to TorBox. The
/// torrent of number 2 is still one of number 2 if another site has it too.
#[tokio::test]
async fn every_private_site_of_a_torrent_must_allow_torbox() {
    let private = held_by(&["Quiet Pier"]);
    for searches in [
        &[&[2, 4][..]][..],
        &[&[4, 2]],
        &[&[2, 4, 3]],
        &[&[2], &[4]],
        &[&[2], &[3]],
        &[&[4], &[2], &[4]],
        &[&[3], &[2], &[3]],
        // Nobody had it for a while.
        &[&[2], &[], &[4]],
        &[&[2], &[], &[3]],
        &[&[2, 4], &[4], &[3], &[4]],
    ] {
        for (restarts, is_silent) in [(false, false), (true, false), (true, true)] {
            let case = format!("{searches:?} {restarts} {is_silent}");
            let sites = [(1, "Harbour"), (2, "Quiet Pier"), (3, "Lighthouse"), (4, "Deep Dock")];
            let mut world = World::without_a_program(Vec::new(), &sites).await;
            for (number, sites) in searches.iter().enumerate() {
                if number == searches.len() - 1 {
                    world.set("torbox").await;
                    world.allow_private(4).await;
                    let rule = json!({ "programs": ["torbox"] });
                    world.rule("Quiet Pier", rule).await;
                    if restarts {
                        world.restart().await;
                    }
                }
                let is_away = is_silent && !sites.contains(&2);
                world.programs(|programs| {
                    programs.silent = if is_away { vec![2] } else { Vec::new() };
                });
                world.search_again(sites).await;
            }
            assert_eq!(world.adds(), 0, "{case}");
            assert_eq!(world.first().await["detail"], private, "{case}");
            let id = world.first().await["id"].clone();
            let (_, all) =
                world.admin(Method::GET, &format!("/requests/{id}/releases"), Value::Null).await;
            assert_eq!(all["releases"][0]["private"], true, "{case}");

            world.allow_private(2).await;
            world.next_job().await;
            world.until_state("downloading").await;
            assert_eq!(world.programs(|programs| programs.count("torbox add")), 1, "{case}");
            world.stop().await;
        }
    }
}

/// A torrent may have several books, and each is another request.
#[tokio::test]
async fn what_one_request_knows_of_a_private_torrent_counts_for_the_others() {
    let world = World::with(&["prowlarr", "torbox"], on_sites(&[2])).await;
    world.ask(SALT).await;
    world.until_reason("service").await;
    world.programs(|programs| programs.releases = on_sites(&[1]));
    let other = world.ask(TIDES).await;
    let is_over = "searches = 1 or state = 'downloading'";
    world.until(&format!("(select {is_over} from request where id = {other})")).await;
    let detail: String = world.one(&format!("select detail from request where id = {other}")).await;
    assert!(detail.contains("private_torrent"), "{detail}");
    assert_eq!(world.adds(), 0);
}

/// The account on a private site is still there once the book is in the library, or
/// once nobody wants it. What a search said of it counts for whoever asks later.
#[tokio::test]
async fn a_private_torrent_is_known_after_its_request() {
    for end in ["done", "removed"] {
        let world = World::with(&ALL_PROGRAMS, on_sites(&[2])).await;
        if end == "removed" {
            world.programs(|programs| programs.down.push("qbittorrent"));
        }
        let id = world.ask(SALT).await;
        if end == "done" {
            world.until_downloading('a').await;
            world.programs(|programs| programs.finish('a'));
            world.until_state("done").await;
        } else {
            world.until_reason("service").await;
            world.take_back(id).await;
            world.an_hour_passes().await;
            world.until("not exists (select 1 from request)").await;
        }
        // The private site says nothing this time, and a public one has a magnet of it.
        world.programs(|programs| {
            programs.releases.extend(on_sites(&[1]));
            programs.silent = vec![2];
        });
        world.admin(Method::DELETE, "/services/qbittorrent", Value::Null).await;
        let other = world.ask(TIDES).await;
        world.until(&format!("(select looked_at > 0 from request where id = {other})")).await;
        world.live(MINUTE).await;
        assert_eq!(world.programs(|programs| programs.count("torbox add")), 0, "{end}");

        // An administrator can still allow it.
        world.allow_private(2).await;
        world.next_job().await;
        world.until_programs(|programs| programs.count("torbox add") == 1).await;
    }
}

/// qBittorrent may take a minute to say no. Another search may find meanwhile that a
/// private site has this torrent too.
#[tokio::test]
async fn what_a_search_finds_meanwhile_counts_before_torbox() {
    let world = World::with(&ALL_PROGRAMS, on_sites(&[1])).await;
    let rule = json!({ "programs": ["qbittorrent", "torbox"] });
    world.rule("Harbour", rule).await;
    world.programs(|programs| {
        programs.down.push("full");
        programs.held = "torrents/add";
    });
    world.ask(SALT).await;
    world.until_programs(|programs| programs.is_waiting).await;
    world.programs(|programs| programs.releases = on_sites(&[1, 2]));
    let other = world.ask(TIDES).await;
    world.until(&format!("(select looked_at > 0 from request where id = {other})")).await;
    world.programs(|programs| {
        programs.down.clear();
        programs.held = "";
    });
    world.live(MINUTE).await;
    assert_eq!(world.programs(|programs| programs.count("torbox add")), 0);
}

/// Number 1 was public when it said that it had this torrent, for another request.
/// It is private now, and does not have it any more.
#[tokio::test]
async fn what_another_request_knows_of_a_site_that_is_private_now_counts() {
    let world = World::with(&ALL_PROGRAMS, on_sites(&[1])).await;
    world.programs(|programs| {
        programs.sites.push((3, "Lighthouse"));
        programs.down.extend(["torbox", "qbittorrent"]);
    });
    world.ask(SALT).await;
    world.until_reason("service").await;
    world.programs(|programs| {
        programs.is_private_now = true;
        programs.releases = on_sites(&[3]);
        programs.down.clear();
    });
    world.ask(TIDES).await;
    world.live(MINUTE).await;
    assert_eq!(world.programs(|programs| programs.count("torbox add")), 0);
}

/// The private site has another name or another number in Prowlarr by now, or is not
/// there. A public one has its torrent. Whatever else is allowed, only its name counts.
#[tokio::test]
async fn a_permission_is_for_the_name_of_a_site() {
    for (case, sites, others) in [
        ("the same", &[(2, "Quiet Pier")][..], &[][..]),
        ("another name", &[(2, "Old Pier")], &[2]),
        ("another number", &[(6, "Quiet Pier")], &[]),
        ("public now", &[(5, "Quiet Pier")], &[]),
        ("installed again", &[(6, "Quiet Pier"), (2, "Deep Dock")], &[2]),
        ("installed again without it", &[(2, "Deep Dock")], &[2]),
        ("gone", &[(4, "Deep Dock")], &[4]),
    ] {
        let world = World::without_a_program(on_sites(&[2]), &[(1, "Harbour"), (2, "Quiet Pier")]);
        let world = world.await;
        world.programs(|programs| {
            programs.sites = [&[(1, "Harbour")], sites].concat();
            programs.silent = sites.iter().map(|site| site.0).collect();
        });
        world.set("torbox").await;
        world.search_again(&[1]).await;
        for site in others {
            world.allow_private(*site).await;
        }
        world.next_job().await;
        world.live(1).await;
        assert_eq!(world.adds(), 0, "{case}");
        assert_eq!(world.first().await["detail"], held_by(&["Quiet Pier"]), "{case}");
        if case == "gone" {
            // TorBox gets another one, and qBittorrent may have this one.
            let other = Known { title: "Good two", ..known("Good two", 'b') };
            world.programs(|programs| programs.releases.push(other));
            world.change("update request set looked_at = 0").await;
            world.next_job().await;
            world.until_downloading('b').await;
            world.set("qbittorrent").await;
            world.ask(TIDES).await;
            world.until_downloading('a').await;
            let done = world.programs(|programs| programs.done.clone());
            let expected =
                ["torbox add", "qbittorrent add"].into_iter().zip([hash('b'), hash('a')]);
            assert_eq!(
                done,
                expected.map(|(add, hash)| format!("{add} {hash}")).collect::<Vec<_>>()
            );
        } else {
            let yes = may_have_private(&["torbox"]);
            assert_eq!(world.rule("Quiet Pier", yes).await, StatusCode::NO_CONTENT);
            world.programs(|programs| programs.allowed.push((0, "Quiet Pier")));
            world.next_job().await;
            world.until_downloading('a').await;
            assert_eq!(world.programs(|programs| programs.count("torbox add")), 1, "{case}");
        }
        world.stop().await;
    }
}

/// It was added again and got number 7, where an administrator says no. Then Prowlarr is
/// installed again, and it has number 2 again, as on the day when they said yes.
#[tokio::test]
async fn a_permission_that_is_withdrawn_does_not_come_back_with_an_old_number() {
    for is_forgotten in [false, true] {
        let sites = [(1, "Harbour"), (2, "Quiet Pier")];
        let world = World::without_a_program(on_sites(&[2]), &sites).await;
        world.allow_private(2).await;
        world.programs(|programs| programs.sites[1].0 = 7);
        world.allow_private(7).await;
        if is_forgotten {
            world.forbid_private(7).await;
        } else {
            let rule = json!({ "programs": ["torbox"], "private_to_torbox": false });
            assert_eq!(world.rule("Quiet Pier", rule).await, StatusCode::NO_CONTENT);
        }
        world.programs(|programs| {
            programs.sites[1].0 = 2;
            programs.allowed.clear();
        });
        world.set("torbox").await;
        world.search_again(&[1]).await;
        world.next_job().await;
        world.live(DAY).await;
        assert_eq!(world.adds(), 0, "{is_forgotten}");
        assert_eq!(world.trackers().await[1]["private_to_torbox"], false, "{is_forgotten}");
        world.stop().await;
    }
}

/// Only the content that the restore replaces knew that a private site has it too.
#[tokio::test]
async fn a_restore_forgets_no_private_torrent() {
    for by_command in [false, true] {
        let mut world = World::with(&["prowlarr", "torbox"], on_sites(&[2])).await;
        let name = world.back_up().await;
        world.ask(SALT).await;
        world.until_reason("service").await;
        if by_command {
            world.stop().await;
            let data = world.restore_by_command(&name, true);
            world.server = Server::on(data, "chapiton.db");
            only_ask(&world.server, &world.address);
            world.wake_up();
        } else {
            world.restore(&name).await;
        }
        assert_eq!(world.one::<i64>("select count(*) from request").await, 0);
        world.programs(|programs| {
            programs.releases = on_sites(&[1]);
            programs.silent = vec![2];
        });
        world.sign_in().await;
        world.ask(SALT).await;
        world.until_reason("service").await;
        assert_eq!(world.adds(), 0, "{by_command}");
        world.allow_private(2).await;
        world.next_job().await;
        world.until_downloading('a').await;
    }
}

/// Nothing but a restore repairs a damaged database. A name is not needed to know that
/// a torrent is private.
#[tokio::test]
async fn a_site_whose_name_is_damaged_stops_nothing() {
    let mut world = World::with(&["prowlarr", "torbox"], on_sites(&[2])).await;
    let name = world.back_up().await;
    world.ask(SALT).await;
    world.until_reason("service").await;
    world
        .change(&format!(
            "insert into torrent_site values ('0', 2, cast(x'ff' as text), 1),
             (cast(x'ff' as text), 2, 'Far Quay', 1), ('{}', 1, cast(x'fe' as text), 0)",
            hash('a')
        ))
        .await;
    world.search_again(&[2]).await;
    assert_eq!(world.first().await["reason"], "service");
    assert!(world.trackers().await[2]["gone"].as_bool().unwrap());
    let sites = "select group_concat(indexer) from torrent_site where private";
    let lost = "nobody can read which torrent a site had";
    let data = world.restore_by_command(&name, true);
    let restored = Db::connect(&data.path().join("chapiton.db")).unwrap();
    let known: String = restored.query_row(sites, [], |row| row.get(0)).unwrap();
    assert_eq!(known, "\u{fffd},Quiet Pier");
    assert!(world.said.lock().unwrap().contains(lost));
    world.restore(&name).await;
    assert_eq!(world.one::<String>(sites).await, "\u{fffd},Quiet Pier");
    assert!(String::from_utf8_lossy(&log().lock().unwrap()).contains(lost));
}

/// Only the search finds its new number. What waits for another site does not put it off.
#[tokio::test]
async fn a_limit_does_not_hide_that_another_site_is_gone() {
    let on = |indexer| Known { indexer, ..known("Good a", 'a') };
    let world = World::asleep(&["prowlarr", "torbox"], vec![on(3), as_file("Good b")]).await;
    world.programs(|programs| {
        programs.sites = vec![(1, "Harbour"), (3, "Lighthouse")];
        programs.fetch_limit = Some((429, ""));
        programs.down.push("full");
    });
    world.wake_up();
    world.ask(SALT).await;
    world.until_reason("service").await;
    world.programs(|programs| {
        programs.sites[1].0 = 5;
        programs.releases[0].indexer = 5;
        programs.down.clear();
    });
    world.next_job().await;
    world.until_downloading('a').await;
    assert_eq!(world.programs(|programs| programs.count("prowlarr file 1")), 1);
}

/// The first site has the most seeders and always says "too many".
#[tokio::test]
async fn a_site_that_is_limited_hides_no_other_site() {
    let on = |indexer, seeders| Known { indexer, seeders, ..as_file("Good one") };
    for says_nothing in [0, 1, 10] {
        let world = World::asleep(&["prowlarr", "qbittorrent"], vec![on(1, 90), on(3, 1)]).await;
        world.programs(|programs| {
            programs.sites = vec![(1, "Harbour"), (3, "Lighthouse")];
            programs.says_hashes = true;
            programs.fetch_limit = Some((429, ""));
            programs.silent = vec![3];
        });
        world.wake_up();
        if says_nothing == 0 {
            world.programs(|programs| programs.silent.clear());
        }
        world.ask(SALT).await;
        world.live(says_nothing * DAY).await;
        world.programs(|programs| programs.silent.clear());
        // The next search may be as far away as the one before.
        world.live((1 + 2 * says_nothing) * DAY).await;
        assert_eq!(world.programs(|programs| programs.count("prowlarr file 3")), 1);
        assert_eq!(world.adds(), 1, "{says_nothing}");
    }
}

/// Numbers that look like chance, and are the same each time.
struct Chance(u64);

impl Chance {
    fn below(&mut self, limit: usize) -> usize {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963);
        ((self.0 >> 33) % limit as u64) as usize
    }

    /// Once in so many times.
    fn is_one_in(&mut self, times: usize) -> bool {
        self.below(times) == 0
    }

    fn some<T: Clone>(&mut self, all: &[T], times: usize) -> Vec<T> {
        all.iter().filter(|_| self.is_one_in(times)).cloned().collect()
    }
}

/// Five sites share six torrents, and everything changes between two searches: who has
/// what and says it, the names and the numbers, who is private, what is allowed, which
/// programs work, and who wants a book. `Programs` knows all that the server was told.
#[tokio::test]
async fn no_order_of_events_sends_a_private_torrent_to_torbox() {
    const NAMES: [&str; 7] =
        ["Harbour", "Quiet Pier", "Lighthouse", "Deep Dock", "Far Quay", "Old Pier", "New Dock"];
    let (mut adds, mut refusals) = (0, 0);
    for order in 0..12 {
        let mut chance = Chance(order);
        let mut world = World::asleep(&["prowlarr", "torbox"], Vec::new()).await;
        world.programs(|programs| programs.sites = (1..=5).zip(NAMES).collect());
        world.admin(Method::PUT, "/requests/settings", json!({ "max_waiting": 100 })).await;
        world.wake_up();
        let mut books = 0;
        for _ in 0..14 {
            world.changes(&mut chance, &NAMES).await;
            let sql = "select group_concat(id) from request where state = 'searching'";
            let waiting = world.one::<Option<String>>(sql).await.unwrap_or_default();
            let waiting: Vec<_> = waiting.split(',').filter(|id| !id.is_empty()).collect();
            if waiting.is_empty() || waiting.len() < 4 && chance.is_one_in(2) {
                books += 1;
                world.ask(&format!("B0BOOK0{books:03}")).await;
            } else {
                // One at a time: only then is it known what the server knew.
                let id = waiting[chance.below(waiting.len())];
                if !chance.is_one_in(3) {
                    world
                        .change(&format!("update request set looked_at = 0 where id = {id}"))
                        .await;
                }
                let sql = format!("update job set run_at = 0 where key = '{id}'");
                world.change(&sql).await;
            }
            world.until_quiet().await;
            assert_eq!(world.programs(|programs| programs.leaked.clone()), [""; 0], "{order}");
            let private = "select count(*) from request where detail like '%private_torrent%'";
            refusals += world.one::<i64>(private).await;
        }
        adds += world.adds();

        // Whatever happened, no request is lost.
        world.set("qbittorrent").await;
        world.programs(|programs| {
            programs.down.clear();
            programs.silent.clear();
            programs.releases = vec![Known { indexer: programs.sites[0].0, ..known("Good", '0') }];
        });
        let sites = world.programs(|programs| programs.sites.clone());
        for (site, _) in sites {
            world.forbid_private(site).await;
        }
        world.change("update request set looked_at = 0").await;
        world.next_job().await;
        world.until_quiet().await;
        let waiting = "select count(*) from request where state = 'searching'";
        assert_eq!(world.one::<i64>(waiting).await, 0, "{order} {}", world.first().await);
        world.stop().await;
    }
    assert!(adds > 20 && refusals > 20, "nothing happens: {adds} {refusals}");
}

/// Two sites that do not say the info hash have two releases. Only the file of the
/// first one tells that it is the torrent of the second one.
#[tokio::test]
async fn a_private_torrent_stays_private_under_another_key() {
    let world = World::asleep(
        &ALL_PROGRAMS,
        vec![Known { indexer: 2, ..as_file("Good 1") }, Known { indexer: 4, ..as_file("Good 2") }],
    )
    .await;
    world.programs(|programs| {
        programs.sites = vec![(2, "Quiet Pier"), (4, "Deep Dock")];
        programs.down.push("qbittorrent add");
    });
    world.allow_private(4).await;
    world.wake_up();
    world.ask(SALT).await;
    world.live(DAY).await;
    assert_eq!(world.one::<i64>("select count(*) from refused_release").await, 1);
    assert_eq!(world.programs(|programs| programs.count("prowlarr file 4")), 1);
    assert_eq!(world.programs(|programs| programs.count("torbox add")), 0);
}

/// Number 1 may give its private torrents to TorBox. Another request reads the same one
/// in a file of number 2 while qBittorrent takes a minute to say no: a file that it
/// fetches now, or that an older version kept without a word about the site.
#[tokio::test]
async fn what_a_file_says_counts_before_the_turn_of_its_request() {
    let release = |indexer| vec![Known { indexer, ..as_file("Good one") }];
    for is_kept in [false, true] {
        let world = World::with(&ALL_PROGRAMS, release(2)).await;
        world.rule("Harbour", may_have_private(&["qbittorrent", "torbox"])).await;
        world.programs(|programs| programs.down.push("full"));
        if is_kept {
            world.ask(TIDES).await;
            world.until_reason("service").await;
            world.change("delete from torrent_site").await;
        }
        world.programs(|programs| {
            programs.releases = release(1);
            programs.held = "torrents/add";
        });
        world.ask(SALT).await;
        world.until_programs(|programs| programs.is_waiting).await;
        world.programs(|programs| programs.releases = release(2));
        if is_kept {
            world.change("update job set run_at = 0 where state = 'queued'").await;
        } else {
            world.ask(TIDES).await;
        }
        world.until("exists (select 1 from torrent_site where indexer_id = 2)").await;
        world.programs(|programs| {
            programs.down.clear();
            programs.held = "";
        });
        world.live(MINUTE).await;
        let count = |done| world.programs(|programs| programs.count(done));
        assert_eq!((count("torbox add"), count("prowlarr file 2")), (0, 1), "{is_kept}");
        world.stop().await;
    }
}

/// The release is on number 3 now, and number 1 has it too. Prowlarr is asked about
/// both.
#[tokio::test]
async fn a_public_site_that_had_the_torrent_may_be_private_now() {
    for (case, at_once, after_a_search) in [
        ("public", 1, 1),
        ("private", 0, 0),
        ("another and private", 0, 0),
        ("public again", 0, 0),
        ("another", 1, 1),
        ("the number is private", 1, 1),
        // It was public to the end.
        ("gone", 1, 1),
    ] {
        let sites = [(1, "Harbour"), (3, "Lighthouse")];
        let world = World::without_a_program(on_sites(&[1, 3]), &sites).await;
        world.programs(|programs| {
            programs.is_private_now = case.ends_with("private");
            if case.starts_with("another") {
                programs.sites[0].1 = "Other Pier";
            }
            if case == "gone" {
                programs.sites.remove(0);
            }
            if case == "the number is private" {
                programs.sites = vec![(5, "Harbour"), (3, "Lighthouse"), (1, "Quiet Pier")];
            }
            // It says nothing about what it has.
            if case != "public again" {
                programs.silent = vec![1];
            }
        });
        if case == "public again" {
            world.change("update torrent_site set private = 1 where indexer_id = 1").await;
        }
        world.set("torbox").await;
        for expected in [at_once, after_a_search] {
            world.next_job().await;
            world.live(1).await;
            assert_eq!(world.adds(), expected, "{case}");
        }
    }
}

/// The name, the number, the link and the pause are those of one site.
#[tokio::test]
async fn the_site_that_is_asked_is_the_one_that_is_named() {
    let file = |indexer| vec![Known { indexer, ..as_file("Good one") }];
    let sites = [(1, "Harbour"), (2, "Quiet Pier")];
    let world = World::without_a_program(Vec::new(), &sites).await;
    world.programs(|programs| {
        programs.says_hashes = true;
        programs.fetch_limit = Some((429, ""));
        programs.releases = file(2);
    });
    world.change("update request set looked_at = 0").await;
    world.next_job().await;
    world.until_reason("service").await;
    world.change("update found_release set limits = 9").await;
    world.programs(|programs| programs.releases = file(1));
    world.set("qbittorrent").await;
    world.change("update request set looked_at = 0").await;
    world.next_job().await;
    world.until_reason("tracker").await;
    assert_eq!(world.first().await["detail"], json!({ "tracker": "Harbour", "problem": "busy" }));
    assert_eq!(world.one::<i64>("select indexer_id from tracker_pause").await, 1);
    assert_eq!(world.one::<i64>("select limits from found_release").await, 1);
    let done = world.programs(|programs| programs.done.clone());
    assert_eq!(done, ["prowlarr file 1"]);
}

// ------------------------------------------------------ Limits of a site

/// Ten books, each with a release of its own that only the first site has.
async fn ten_books() -> World {
    const TITLES: [&str; 10] = [
        "Good book 000",
        "Good book 001",
        "Good book 002",
        "Good book 003",
        "Good book 004",
        "Good book 005",
        "Good book 006",
        "Good book 007",
        "Good book 008",
        "Good book 009",
    ];
    World::start(TITLES.map(as_file).to_vec()).await
}

async fn ask_for_ten(world: &World) {
    for number in 0..10 {
        world.ask(&format!("B0BOOK000{number}")).await;
    }
}

/// It is the account of the owner that is limited, and not one book.
#[tokio::test]
async fn a_site_that_says_too_many_is_left_alone() {
    for (status, problem) in [(429, "busy"), (403, "refused")] {
        let world = ten_books().await;
        world.programs(|programs| {
            programs.fetch_limit = Some((status, ""));
            programs.held = "/1/download";
        });
        ask_for_ten(&world).await;
        // Two of them ask at the same second, and hear of one limit.
        world.until_programs(|programs| programs.count("prowlarr file") == 2).await;
        world.programs(|programs| programs.held = "");
        world.live(1).await;
        assert_eq!(world.fetches(), 2);
        for (hours, count) in [(1, 1), (4, 1), (12, 1), (24, 1), (24, 1), (7, 0)] {
            let before = world.fetches();
            world.live(hours * HOUR - MINUTE).await;
            assert_eq!(world.fetches(), before, "{hours}");
            world.live(MINUTE).await;
            assert_eq!(world.fetches(), before + count, "{hours}");
        }
        assert_eq!(world.one::<i64>("select count(*) from refused_release").await, 0);
        let to_do = world.to_do().await;
        assert_eq!(to_do.len(), 10);
        for one in to_do {
            assert_eq!((&one["state"], &one["reason"]), (&json!("searching"), &json!("tracker")));
            let detail = json!({ "tracker": "Harbour", "problem": problem });
            assert_eq!(one["detail"], detail);
        }

        // The site is patient again: every book has its torrent, and the next limit
        // starts from the beginning.
        world.programs(|programs| {
            programs.fetch_limit = None;
            programs.down.push("full");
        });
        let before = world.fetches();
        world.live(DAY).await;
        assert_eq!(world.fetches(), before + 10);
        assert_eq!(world.one::<i64>("select count(*) from tracker_pause").await, 0);
        world.no_secret_came_out().await;
    }
}

/// It may only refuse this one. The others ask first when the pause is over.
#[tokio::test]
async fn a_book_that_is_always_refused_does_not_stand_before_the_others() {
    let world = ten_books().await;
    world.programs(|programs| {
        programs.fetch_limit = Some((403, ""));
        programs.limited_title = "0";
    });
    world.ask("B0BOOK0000").await;
    world.until_reason("tracker").await;
    let other = world.ask("B0BOOK0001").await;
    world.live(HOUR - MINUTE).await;
    assert_eq!((world.fetches(), world.adds()), (1, 0));
    // It may come during the turn of the other one, which is 10 minutes.
    world.live(15 * MINUTE).await;
    assert_eq!((world.fetches(), world.adds()), (3, 1));
    let state: String = world.one(&format!("select state from request where id = {other}")).await;
    assert_eq!(state, "downloading");
    // Then it is a first limit again.
    assert_eq!(world.one::<i64>("select refusals from tracker_pause").await, 1);
}

#[tokio::test]
async fn a_site_says_how_long_to_wait() {
    let day = 24 * 60;
    for (later, minutes) in
        [("7200", 120), ("5", 1), ("8640000", day), ("0", 60), ("", 60), ("soon", 60)]
    {
        let world = World::start(vec![as_file("Good one")]).await;
        world.programs(|programs| programs.fetch_limit = Some((429, later)));
        world.ask(SALT).await;
        world.until_reason("tracker").await;
        let pause = format!("select (until - {NOW} + 59999) / 60000 from tracker_pause");
        assert_eq!(world.one::<i64>(&pause).await, minutes, "{later}");
        // It says "in a moment" each time: it is not believed for ever.
        world.live(3 * DAY).await;
        assert!(world.fetches() <= 8, "{later} {}", world.fetches());
    }
}

/// The dates of the database are all that a new server knows.
#[tokio::test]
async fn the_limit_of_a_site_outlives_the_server() {
    let world = World::asleep(&["prowlarr", "qbittorrent"], vec![as_file("Good one")]).await;
    let pause = format!("insert into tracker_pause values (1, 'busy', 2, {NOW} + {HOUR})");
    world.change(&pause).await;
    world.ask(SALT).await;
    world.wake_up();
    world.until_reason("tracker").await;
    assert_eq!(world.fetches(), 0);
    // A date from a clock that was ahead holds nothing back.
    world.change("update tracker_pause set until = until + 315360000000").await;
    world.next_job().await;
    world.until_state("downloading").await;
    assert_eq!(world.fetches(), 1);
}

#[tokio::test]
async fn another_site_may_give_the_book_meanwhile() {
    let other = Known { indexer: 2, ..known("Good two", 'b') };
    let world = World::start(vec![as_file("Good one"), other.clone()]).await;
    world.programs(|programs| programs.fetch_limit = Some((429, "")));
    world.ask(SALT).await;
    world.until_downloading('b').await;
    assert_eq!((world.fetches(), world.adds()), (1, 1));
    assert_eq!(world.one::<i64>("select count(*) from refused_release").await, 0);

    // It only comes later, and the search has its usual dates: the end of a pause
    // is no reason to ask every site again.
    let world = World::start(vec![as_file("Good one")]).await;
    world.programs(|programs| programs.fetch_limit = Some((429, "600")));
    world.ask(SALT).await;
    world.until_reason("tracker").await;
    world.live(30 * MINUTE).await;
    assert_eq!((world.fetches(), world.programs(|programs| programs.searches)), (2, 2));
    world.programs(|programs| programs.releases.push(other));
    world.live(30 * MINUTE).await;
    world.until_downloading('b').await;
    assert_eq!((world.fetches(), world.adds()), (2, 1));
}

/// A site counts the searches of an account too.
#[tokio::test]
async fn a_site_that_says_too_many_is_not_searched() {
    for status in [429, 403] {
        let world = ten_books().await;
        world.programs(|programs| programs.search_limit = Some((status, "")));
        ask_for_ten(&world).await;
        world.live(HOUR - MINUTE).await;
        let first = world.programs(|programs| programs.queries.len());
        assert!((1..=2).contains(&first), "{first}");
        assert_eq!(world.first().await["reason"], "tracker");
        assert_eq!(world.first().await["detail"]["tracker"], "Harbour");
        world.live(2 * DAY).await;
        let searches = world.programs(|programs| programs.queries.len());
        assert!(searches <= 10, "{searches}");
        assert_eq!(world.fetches(), 0);
        world.programs(|programs| {
            programs.search_limit = None;
            programs.down.push("full");
        });
        world.live(DAY).await;
        assert_eq!(world.fetches(), 10);
        world.no_secret_came_out().await;
    }
}

/// While a site is left alone nobody knows whether it still has what it had.
#[tokio::test]
async fn what_a_limited_site_had_is_not_forgotten() {
    // An administrator took one that nobody takes by itself.
    let world = World::start(vec![as_file("Maybe one")]).await;
    let id = world.ask(SALT).await;
    world.until_reason("doubtful").await;
    world.programs(|programs| programs.fetch_limit = Some((429, "86400")));
    let key: String = world.one("select release_key from found_release").await;
    world.post(&format!("/requests/{id}/releases"), json!({ "key": key })).await;
    world.until_reason("tracker").await;
    world.live(12 * HOUR).await;
    assert_eq!(world.programs(|programs| programs.queries.len()), 2);
    world.programs(|programs| programs.fetch_limit = None);
    world.live(13 * HOUR).await;
    world.until_state("downloading").await;
    assert_eq!(world.fetches(), 2);

    // The same torrent is on a public site now: it is still a private one.
    let private = Known { indexer: 2, ..known("Good one", 'a') };
    let world = World::with(&["prowlarr", "torbox"], vec![private.clone()]).await;
    world.ask(SALT).await;
    world.until_reason("service").await;
    let pause = format!("insert into tracker_pause values (2, 'busy', 1, {NOW} + {DAY})");
    world.change(&pause).await;
    world.programs(|programs| programs.releases.push(Known { indexer: 1, ..private }));
    world.live(12 * HOUR).await;
    assert_eq!(world.adds(), 0);
}

/// Whatever the time that a download may stand still.
#[tokio::test]
async fn a_site_that_is_limited_for_three_days_is_for_an_administrator() {
    let world = World::start(vec![as_file("Good one")]).await;
    world.admin(Method::PUT, "/requests/settings", json!({ "stalled_hours": 720 })).await;
    world.programs(|programs| programs.fetch_limit = Some((429, "")));
    world.ask(SALT).await;
    world.live(3 * DAY - MINUTE).await;
    assert!(world.to_do().await.is_empty());
    world.live(MINUTE).await;
    let one = &world.to_do().await[0];
    assert_eq!((&one["reason"], &one["detail"]["tracker"]), (&json!("tracker"), &json!("Harbour")));
}

// --------------------------------------------------------------- Search

#[tokio::test]
async fn a_book_that_nobody_has_is_looked_for_less_and_less() {
    let world = World::start(vec![known("Bad one", 'a')]).await;
    world.ask(SALT).await;
    world.until_reason("nothing").await;
    let mut pauses = Vec::new();
    for searches in 1..=13 {
        world.until(&format!("(select searches = {searches} from request)")).await;
        pauses.push(world.one::<i64>("select (next_at - updated_at) / 60000 from request").await);
        world.change("update request set looked_at = 0").await;
        world.next_job().await;
    }
    let hours = [1, 2, 4, 8, 16, 32, 64, 128, 256, 512, 720, 720, 720];
    assert_eq!(pauses, hours.map(|hours| hours * 60));
    // With the author first, then with the title alone.
    world.programs(|programs| {
        assert_eq!(programs.queries[..2], ["the salt road ada fields", "the salt road"]);
    });
    let (_, mine) = world.listener(Method::GET, "/requests", Value::Null).await;
    assert_eq!(mine["items"][0]["state"], "searching");
    assert!(mine["items"][0]["next_at"].is_i64());

    // Somebody shares it at last.
    world.programs(|programs| programs.releases.push(known("Good one", 'b')));
    world.next_job().await;
    world.until_state("downloading").await;
}

#[tokio::test]
async fn an_empty_answer_is_not_believed_at_once() {
    let world = World::start(vec![]).await;
    world.ask(SALT).await;
    for (searches, minutes) in [(1, 10), (2, 10), (3, 240)] {
        world.until(&format!("(select searches = {searches} from request)")).await;
        let pause: i64 = world.one("select (next_at - updated_at) / 60000 from request").await;
        assert_eq!(pause, minutes);
        world.next_job().await;
    }
}

#[tokio::test]
async fn only_the_right_book_is_taken_by_itself() {
    // With the real choice.
    let titles = [
        ("Ada Fields - The Salt Road 2 - Low Tide [MP3 64kbps]", 'a'),
        ("Ada Fields - The Salt Road [MP3 64kbps]", 'b'),
        ("The Salt Road (movie) 1080p", 'c'),
    ];
    let releases = titles.map(|(title, letter)| known(title, letter)).to_vec();
    let world = World::asleep(&["prowlarr", "qbittorrent"], releases).await;
    world.wake_up_with(Rules { rank: choose::rank, shelve, clean, look: LOOK });
    let id = world.ask(SALT).await;
    world.until_downloading('b').await;
    let path = format!("/requests/{id}/releases");
    let (_, found) = world.admin(Method::GET, &path, Value::Null).await;
    let verdicts: Vec<_> = found["releases"].as_array().unwrap().iter().collect();
    assert_eq!((&verdicts[0]["verdict"], &verdicts[0]["key"]), (&json!("good"), &json!(hash('b'))));
    assert!(verdicts[1..].iter().all(|one| one["verdict"] != "good"), "{found}");
    assert!(verdicts.iter().all(|one| one["reasons"].is_array()));
}

#[tokio::test]
async fn a_doubt_waits_for_a_person() {
    let world = World::start(vec![known("Maybe one", 'a'), known("Bad one", 'b')]).await;
    let id = world.ask(SALT).await;
    world.until_reason("doubtful").await;
    assert_eq!(world.adds(), 0);
    // It is looked for again by itself, and an administrator may be faster.
    let first = world.first().await;
    assert_eq!((&first["state"], first["next_at"].is_i64()), (&json!("searching"), true));
    let to_do = async || {
        let (_, all) = world.admin(Method::GET, "/requests/all?to_do=true", Value::Null).await;
        all["items"].as_array().unwrap().len()
    };
    assert_eq!(to_do().await, 1);
    let path = format!("/requests/{id}/releases");
    let (_, found) = world.admin(Method::GET, &path, Value::Null).await;
    assert_eq!(
        found,
        json!({ "looked_at": found["looked_at"], "releases": [
            { "key": hash('a'), "title": "Maybe one", "size": SIZE, "indexer": "Harbour",
              "private": false, "seeders": 4, "verdict": "doubtful", "reasons": ["no_author"],
              "refused": null, "current": false },
            { "key": hash('b'), "title": "Bad one", "size": SIZE, "indexer": "Harbour",
              "private": false, "seeders": 4, "verdict": "wrong", "reasons": ["other_title"],
              "refused": null, "current": false },
        ] })
    );
    let (status, _) = world.admin(Method::POST, &path, json!({ "key": "nothing" })).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Even a wrong one: the administrator knows better.
    world.post(&path, json!({ "key": hash('b') })).await;
    world.until_downloading('b').await;
    assert_eq!(to_do().await, 0);
    let (_, found) = world.admin(Method::GET, &path, Value::Null).await;
    assert_eq!(found["releases"][1]["current"], true);
    // Then another one instead.
    world.post(&path, json!({ "key": hash('a') })).await;
    world.until_downloading('a').await;
    world.until("(select count(*) = 1 from download)").await;
    let removed = format!("qbittorrent delete {} true", hash('b'));
    assert_eq!(world.programs(|programs| programs.count(&removed)), 1);
    let (status, _) = world.admin(Method::POST, &path, json!({ "key": hash('a') })).await;
    assert_eq!(status, StatusCode::CONFLICT, "it is this one already");
    world.no_secret_came_out().await;
}

// ------------------------------------------------------------ Accidents

/// The download stands still for this long, while somebody looks at it.
async fn stand_still(world: &World, hours: i64) {
    let sql = format!("update download set moved_at = moved_at - {}", hours * HOUR);
    world.change(&sql).await;
}

#[tokio::test]
async fn a_dead_release_is_fetched_once_and_never_again() {
    let world = World::start(vec![known("Good 1", 'a'), known("Good 2", 'b')]).await;
    let id = world.ask(SALT).await;
    world.until_downloading('a').await;
    stand_still(&world, 2).await;
    world.until_reason("slow").await;
    stand_still(&world, 21).await;
    world.next_job().await;
    assert_eq!(world.first().await["download"]["title"], "Good 1", "not for a day yet");
    stand_still(&world, 2).await;
    world.until_downloading('b').await;
    // What nobody could finish serves nobody.
    world.until("(select count(*) = 1 from download)").await;
    let removed = format!("qbittorrent delete {} true", hash('a'));
    assert_eq!(world.programs(|programs| programs.count(&removed)), 1);
    let refused = "select reason from refused_release";
    assert_eq!(world.one::<String>(refused).await, "stalled");

    // The other one too: then it waits, and the same ones are not tried again.
    stand_still(&world, 30).await;
    world.until_reason("nothing").await;
    for searches in 2..5 {
        world.change("update request set looked_at = 0").await;
        world.next_job().await;
        world.until(&format!("(select searches = {searches} from request)")).await;
    }
    world.post(&format!("/requests/{id}/retry"), Value::Null).await;
    world.until("(select searches = 1 from request)").await;
    assert_eq!(world.adds(), 2);

    // Not even for a new request of the same book.
    world.take_back(id).await;
    world.an_hour_passes().await;
    world.until("not exists (select 1 from request)").await;
    world.ask(SALT).await;
    world.until_reason("nothing").await;
    assert_eq!(world.adds(), 2);

    // A person may still take it.
    let id = world.first().await["id"].as_i64().unwrap();
    world.post(&format!("/requests/{id}/releases"), json!({ "key": hash('a') })).await;
    world.until_downloading('a').await;
}

#[tokio::test]
async fn the_wrong_book_never_comes_into_the_library() {
    let mut wrong = known("Good 1", 'a');
    wrong.files = vec![("Salt/1.mp3", b"the wrong sound".to_vec())];
    let world = World::start(vec![wrong, known("Good 2", 'b')]).await;
    world.ask(SALT).await;
    world.until_downloading('a').await;
    world.programs(|programs| programs.finish('a'));
    world.until_downloading('b').await;
    world.programs(|programs| programs.finish('b'));
    world.until_state("done").await;
    assert_eq!(world.one::<i64>("select count(*) from item").await, 1);
    // It is whole, so it goes on serving others, and the administrator knows.
    assert_eq!(world.programs(|programs| programs.count("qbittorrent delete")), 0);
    let (_, kept) = world.admin(Method::GET, "/requests/files", Value::Null).await;
    let folder = format!("/downloads/chapiton/{}", hash('a'));
    let line = &kept["items"][0];
    assert_eq!((&line["folder"], &line["reason"]), (&json!(folder), &json!("unused")));
    assert_eq!(kept["items"].as_array().unwrap().len(), 1);
    for expected in [StatusCode::NO_CONTENT, StatusCode::NOT_FOUND] {
        let path = format!("/requests/files/{}", line["id"]);
        assert_eq!(world.admin(Method::DELETE, &path, Value::Null).await.0, expected);
    }
}

/// One that plays, but whose tags do not say for sure which book it is.
fn strange(title: &'static str, letter: char) -> Known {
    Known { files: vec![("Salt/1.mp3", b"a strange sound".to_vec())], ..known(title, letter) }
}

#[tokio::test]
async fn a_download_that_may_be_another_book_waits_for_a_person() {
    let world = World::start(vec![strange("Good 1", 'a'), known("Good 2", 'b')]).await;
    let id = world.ask(SALT).await;
    world.until_downloading('a').await;
    world.programs(|programs| programs.finish('a'));
    world.until_reason("to_check").await;

    // Nothing is thrown away, and nothing goes on without a person.
    let first = world.first().await;
    assert_eq!((&first["state"], &first["next_at"]), (&json!("stopped"), &Value::Null));
    assert_eq!(first["detail"], json!({ "reason": "doubtful_title" }));
    assert_eq!(first["release_key"], hash('a'));
    assert_eq!(first["download"]["title"], "Good 1");
    assert_eq!(world.one::<i64>("select count(*) from refused_release").await, 0);
    assert_eq!(world.one::<i64>("select count(*) from item").await, 0);
    let (_, all) = world.admin(Method::GET, "/requests/all?to_do=true", Value::Null).await;
    assert_eq!(all["items"].as_array().unwrap().len(), 1);
    // The person who asked does not read why.
    let (_, mine) = world.listener(Method::GET, "/requests", Value::Null).await;
    assert_eq!(mine["items"][0]["reason"], "to_check");
    assert!(!mine.to_string().contains("doubtful"), "{mine}");

    // To look at it once more changes nothing.
    world.post(&format!("/requests/{id}/retry"), Value::Null).await;
    world.until_reason("to_check").await;
    // An answer about another release is not about this one.
    let path = format!("/requests/{id}/confirm");
    let (status, _) = world.admin(Method::POST, &path, json!({ "key": hash('b') })).await;
    assert_eq!(status, StatusCode::CONFLICT);

    // The disk is full just then: what the person said is not forgotten.
    let full = world.server.dir.path().join("full");
    fs::write(&full, "").unwrap();
    world.post(&path, world.seen().await).await;
    world.until_reason("disk_full").await;
    fs::remove_file(full).unwrap();
    world.next_job().await;
    world.until_state("done").await;
    assert_eq!(world.adds(), 1);
    let (status, _) = world.admin(Method::POST, &path, world.seen().await).await;
    assert_eq!(status, StatusCode::CONFLICT, "there is no doubt any more");
}

/// Nobody would ever know that it is still there.
#[tokio::test]
async fn what_its_program_never_removes_is_for_an_administrator() {
    for (program, fault) in [
        ("torbox", "nothing about it"),
        ("torbox", "torbox delete"),
        ("qbittorrent", "qbittorrent delete"),
    ] {
        let world = World::with(&["prowlarr", program], vec![known("Good one", 'a')]).await;
        let id = world.ask(SALT).await;
        world.until_downloading('a').await;
        world.until("(select seen_at > created_at from download)").await;
        world.programs(|programs| {
            programs.down.push(fault);
            if fault == "nothing about it" {
                programs.broken = 50;
                programs.item(50)["progress"] = json!(1.0);
            }
        });
        world.post(&format!("/requests/{id}/refuse"), json!({})).await;
        world.until("(select stuck_at is not null from download)").await;
        let kept = async || {
            let (_, kept) = world.admin(Method::GET, "/requests/files", Value::Null).await;
            kept["items"].clone()
        };
        // The clock may have been ahead.
        world.change("update download set stuck_at = stuck_at + 315360000000").await;
        world.until("(select stuck_at < seen_at + 60000 from download)").await;
        // Not before a day, however many times it is asked.
        world.change(&format!("update download set stuck_at = stuck_at - {}", 23 * HOUR)).await;
        let last = format!("(select max(id) from job where kind = '{}')", WATCH.name);
        let looks = world.one::<i64>(&format!("select {last}")).await;
        world.until(&format!("{last} >= {looks} + 2")).await;
        assert_eq!(kept().await, json!([]), "{fault}");
        world.change(&format!("update download set stuck_at = stuck_at - {HOUR}")).await;
        world.until("not exists (select 1 from download)").await;
        let kept = &kept().await[0];
        let folder = match program {
            "torbox" => String::new(),
            _ => format!("/downloads/chapiton/{}", hash('a')),
        };
        assert_eq!((&kept["title"], &kept["folder"]), (&json!("Good one"), &json!(folder)));
        assert_eq!(kept["reason"], "not_removed", "{fault}");
        // Nor is it asked for any more.
        world.until("not exists (select 1 from job where state in ('queued', 'running'))").await;
    }
}

/// Nobody can ask it any more, and the torrent goes on there.
#[tokio::test]
async fn what_stays_in_a_program_that_was_taken_away_is_told() {
    for (program, folder) in
        [("qbittorrent", format!("/downloads/chapiton/{}", hash('a'))), ("torbox", String::new())]
    {
        let world = World::with(&["prowlarr", program], vec![known("Good one", 'a')]).await;
        let id = world.ask(SALT).await;
        world.until_downloading('a').await;
        world.until(&format!("(select folder = '{folder}' from download)")).await;
        world.admin(Method::DELETE, &format!("/services/{program}"), Value::Null).await;
        world.post(&format!("/requests/{id}/refuse"), json!({})).await;
        world.until("not exists (select 1 from download)").await;
        let (_, kept) = world.admin(Method::GET, "/requests/files", Value::Null).await;
        let kept = &kept["items"][0];
        assert_eq!((&kept["title"], &kept["folder"]), (&json!("Good one"), &json!(folder)));
        assert_eq!(kept["reason"], "not_removed");
    }
}

#[tokio::test]
async fn a_doubt_about_one_release_says_nothing_about_the_next_one() {
    let releases = vec![strange("Good 1", 'a'), strange("Good 2", 'b'), strange("Maybe 3", 'c')];
    let world = World::start(releases).await;
    let id = world.ask(SALT).await;
    let next = format!("/requests/{id}/next");
    let stopped = |letter| {
        format!("(select release_key = '{}' and state = 'stopped' from request)", hash(letter))
    };
    world.until_downloading('a').await;
    world.programs(|programs| programs.finish('a'));
    world.until(&stopped('a')).await;
    // "It is not this book." Its files stay, and it is never fetched again.
    world.post(&next, world.seen().await).await;
    world.until_downloading('b').await;
    assert_eq!(world.one::<String>("select release_key from refused_release").await, hash('a'));
    assert_eq!(world.programs(|programs| programs.count("qbittorrent delete")), 0);
    world.programs(|programs| programs.finish('b'));
    world.until(&stopped('b')).await;

    // Whoever takes one by hand saw its name, and not its files.
    let releases = format!("/requests/{id}/releases");
    world.post(&releases, json!({ "key": hash('c') })).await;
    world.until_downloading('c').await;
    world.programs(|programs| programs.finish('c'));
    world.until(&stopped('c')).await;
    assert_eq!(world.one::<i64>("select count(*) from item").await, 0);

    // What is broken is refused, whatever a person says about it.
    let file = world.programs(|programs| programs.disk.clone());
    let file = file.join("chapiton").join(hash('c')).join("Salt/1.mp3");
    fs::write(file, "a wrong strange").unwrap();
    world.post(&format!("/requests/{id}/confirm"), world.seen().await).await;
    world.until("exists (select 1 from refused_release where reason = 'wrong_book')").await;
}

#[tokio::test]
async fn what_a_crash_left_in_the_library_goes_away_with_the_request() {
    // Each end that has no other run of the same request.
    for end in ["refuse", "next", "releases", "by hand", "other folder"] {
        let world = World::start(vec![known("Good 1", 'a'), known("Maybe 2", 'b')]).await;
        let books = world.media.path().join("books");
        let panics = world.server.dir.path().join("panics");
        fs::write(&panics, "").unwrap();
        let id = world.ask(SALT).await;
        world.until_state("downloading").await;
        world.programs(|programs| programs.finish('a'));
        world.until_reason("failed").await;
        fs::remove_file(panics).unwrap();
        let hidden = books.join(format!(".{SALT}"));
        assert!(hidden.exists());
        let path = format!("/requests/{id}/{end}");
        match end {
            "refuse" => world.post(&path, json!({})).await,
            "next" => {
                world.post(&path, world.seen().await).await;
                // Even if nobody wants the book any more.
                let path = format!("/requests/{id}");
                world.listener(Method::DELETE, &path, Value::Null).await;
            }
            "releases" => world.post(&path, json!({ "key": hash('b') })).await,
            _ => {
                if end == "by hand" {
                    by_hand(&world).await;
                } else {
                    let other = world.media.path().join("other");
                    fs::create_dir_all(&other).unwrap();
                    let sql = "insert into library_folder values (8, 1, '";
                    world.change(&format!("{sql}{}')", other.to_str().unwrap())).await;
                    let folder = json!({ "folder": 8 });
                    let answer = world.admin(Method::PUT, "/requests/settings", folder).await;
                    assert_eq!(answer.0, StatusCode::OK);
                }
                world.post(&format!("/requests/{id}/retry"), Value::Null).await;
                world.until_state("done").await;
            }
        }
        let start = Instant::now();
        while hidden.exists() {
            assert!(start.elapsed() < Duration::from_secs(5), "{end}");
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }
}

#[tokio::test]
async fn a_full_disk_is_not_a_bad_release() {
    let world = World::start(vec![known("Good 1", 'a'), known("Good 2", 'b')]).await;
    let full = world.server.dir.path().join("full");
    fs::write(&full, "").unwrap();
    world.ask(SALT).await;
    world.until_state("downloading").await;
    world.programs(|programs| programs.finish('a'));
    world.until_reason("disk_full").await;
    let mut pauses = Vec::new();
    for failures in 1..=28 {
        world.until(&format!("(select failures = {failures} from request)")).await;
        pauses.push(world.one::<i64>("select (next_at - updated_at) / 60000 from request").await);
        world.next_job().await;
    }
    assert_eq!(pauses[..6], [5, 10, 20, 40, 60, 60]);
    let (hours, a_day) = (pauses.iter().sum::<i64>() / 60, 24..30);
    assert!(a_day.contains(&hours), "{hours}");
    world.until_state("stopped").await;
    let first = world.first().await;
    assert_eq!((&first["reason"], &first["next_at"]), (&json!("disk_full"), &Value::Null));

    // Somebody made room.
    fs::remove_file(full).unwrap();
    world.post(&format!("/requests/{}/retry", first["id"]), Value::Null).await;
    world.until_state("done").await;
    assert_eq!(world.adds(), 1);
    assert_eq!(world.one::<i64>("select count(*) from refused_release").await, 0);
}

#[tokio::test]
async fn a_program_that_is_down_for_a_day_loses_nothing() {
    let world = World::start(vec![known("Good 1", 'a'), known("Good 2", 'b')]).await;
    // Before the search.
    world.programs(|programs| programs.down.push("prowlarr"));
    world.ask(SALT).await;
    for (failures, pause) in [(1, 5), (2, 10), (3, 20), (4, 40), (5, 60), (6, 60)] {
        world.until(&format!("(select failures = {failures} from request)")).await;
        let sql = "select (next_at - updated_at) / 60000 from request";
        assert_eq!(world.one::<i64>(sql).await, pause);
        world.next_job().await;
    }
    let first = world.first().await;
    assert_eq!((&first["state"], &first["reason"]), (&json!("searching"), &json!("service")));
    assert_eq!(first["detail"], json!({ "service": "prowlarr", "problem": "failed" }));
    let (_, mine) = world.listener(Method::GET, "/requests", Value::Null).await;
    assert!(mine["items"][0].get("detail").is_none(), "only an administrator can repair it");

    // During the download. Nobody can say that it stands still.
    world.programs(|programs| programs.down.clear());
    world.next_job().await;
    world.until_downloading('a').await;
    world.programs(|programs| programs.down.push("qbittorrent"));
    world.until_reason("service").await;
    let day = "update download set moved_at = moved_at - 90000000, seen_at = seen_at - 90000000";
    world.change(day).await;
    world.next_job().await;
    world.programs(|programs| programs.down.clear());
    world.until_reason("").await;
    assert_eq!(world.first().await["download"]["title"], "Good 1");

    // Just before the end.
    world.programs(|programs| programs.finish('a'));
    world.until_state("done").await;
    assert_eq!(world.adds(), 1);
    assert_eq!(world.one::<i64>("select count(*) from refused_release").await, 0);
}

#[tokio::test]
async fn a_program_that_cannot_take_it_leaves_it_to_the_next_one() {
    let world = World::with(&ALL_PROGRAMS, vec![known("Good one", 'a')]).await;
    // Too many calls: it surely does not have the torrent.
    world.programs(|programs| programs.down.push("torbox"));
    world.ask(SALT).await;
    world.until_state("downloading").await;
    assert_eq!(world.first().await["download"]["program"], "qbittorrent");
    world.no_secret_came_out().await;
}

#[tokio::test]
async fn a_program_that_may_have_the_torrent_is_asked_again_before_the_next_one() {
    for is_back in [true, false] {
        let world = World::with(&ALL_PROGRAMS, vec![known("Good one", 'a')]).await;
        world.programs(|programs| programs.down.push("torbox add"));
        world.ask(SALT).await;
        for failures in 1..=(if is_back { 1 } else { 2 }) {
            world.until(&format!("(select failures = {failures} from request)")).await;
            assert_eq!(world.programs(|programs| programs.count("qbittorrent add")), 0);
            if is_back {
                world.programs(|programs| programs.down.clear());
            }
            world.next_job().await;
        }
        world.until_state("downloading").await;
        let expected = if is_back { (2, 0) } else { (3, 1) };
        let count = world
            .programs(|programs| (programs.count("torbox add"), programs.count("qbittorrent add")));
        assert_eq!(count, expected);
    }
}

/// The one before may have it by now: both would fetch it.
#[tokio::test]
async fn a_program_is_not_asked_again_once_the_next_one_was() {
    let world = World::with(&ALL_PROGRAMS, vec![known("Good one", 'a')]).await;
    world.programs(|programs| programs.down = vec!["torbox add", "qbittorrent"]);
    world.ask(SALT).await;
    for failures in 1..=6 {
        world.until(&format!("(select failures = {failures} from request)")).await;
        if failures == 3 {
            world.programs(|programs| programs.down = vec!["qbittorrent"]);
        }
        world.next_job().await;
    }
    world.programs(|programs| programs.down.clear());
    world.until("(select failures = 7 or state = 'downloading' from request)").await;
    world.next_job().await;
    world.until_state("downloading").await;
    assert_eq!(world.first().await["download"]["program"], "qbittorrent");
    assert_eq!(world.programs(|programs| programs.count("torbox add")), 3);
}

/// Others get it from there now, like all that is whole.
#[tokio::test]
async fn what_becomes_whole_before_it_leaves_stays() {
    let world = World::start(vec![known("Good one", 'a')]).await;
    let id = world.ask(SALT).await;
    world.until_downloading('a').await;
    world.programs(|programs| programs.down.push("qbittorrent"));
    world.post(&format!("/requests/{id}/refuse"), json!({})).await;
    world.programs(|programs| {
        programs.finish('a');
        programs.down.clear();
    });
    world.until("not exists (select 1 from download)").await;
    assert_eq!(world.programs(|programs| programs.count("qbittorrent delete")), 0);
    let (_, kept) = world.admin(Method::GET, "/requests/files", Value::Null).await;
    assert_eq!(kept["items"][0]["reason"], "unused");
}

#[tokio::test]
async fn a_release_counts_as_dead_only_if_the_program_works() {
    let mut first = known("Good 1", 'a');
    INFO_HASH.clone_into(&mut first.hash);
    let world = World::start(vec![first, known("Good 2", 'b')]).await;
    // An indexer that is gone: Prowlarr says that it failed itself.
    world.programs(|programs| programs.down.push("file"));
    world.ask(SALT).await;
    for failures in 1..=4 {
        world.until(&format!("(select failures = {failures} from request)")).await;
        // During the third one, all of it is down. That does not count.
        if failures == 3 {
            world.programs(|programs| programs.down.push("prowlarr"));
            for failures in 4..=9 {
                world.next_job().await;
                world.until(&format!("(select failures = {failures} from request)")).await;
            }
            world.programs(|programs| programs.down.retain(|name| *name == "file"));
            world.change("update request set failures = 3").await;
        }
        assert_eq!(world.adds(), 0);
        world.next_job().await;
    }
    world.until_downloading('b').await;
    assert_eq!(world.programs(|programs| programs.count("prowlarr file")), 5);
    assert_eq!(world.one::<String>("select reason from refused_release").await, "failed");
    world.no_secret_came_out().await;

    // A week later it may be there again.
    world.change("update refused_release set created_at = created_at - 604900000").await;
    world.programs(|programs| programs.down.clear());
    let id = world.first().await["id"].as_i64().unwrap();
    world.post(&format!("/requests/{id}/next"), world.seen().await).await;
    world.until("exists (select 1 from download where title = 'Good 1')").await;
}

#[tokio::test]
async fn a_download_that_is_cut_at_its_start_is_made_once() {
    let world = World::asleep(&["prowlarr", "qbittorrent"], vec![known("Good one", 'a')]).await;
    world.programs(|programs| programs.held = "torrents/add");
    world.wake_up();
    world.ask(SALT).await;
    world.until("exists (select 1 from download where state = 'starting')").await;
    world.until_programs(|programs| !programs.done.is_empty()).await;
    // qBittorrent has it, and the server is killed before it reads the answer.
    let state = "select state || (select state from download) from request";
    assert_eq!(world.one::<String>(state).await, "searchingstarting");
    let job = "select id from job where state = 'running'";
    let path = format!("/jobs/{}", world.one::<i64>(job).await);
    world.admin(Method::DELETE, &path, Value::Null).await;
    world.programs(|programs| programs.held = "");
    // `plan` finds what has no job any more.
    world.until_state("downloading").await;
    assert_eq!(world.one::<i64>("select count(*) from download").await, 1);
    assert_eq!(world.programs(|programs| programs.torrents.len()), 1);
}

/// A small machine may start with a wrong clock, and correct it later.
#[tokio::test]
async fn a_date_from_a_clock_that_was_ahead_holds_nothing_back() {
    let world = World::start(vec![]).await;
    // The job may run at this moment: then its next run gets the wrong date.
    let ahead = async |kind: &'static Kind| {
        let sql =
            "update job set run_at = run_at + 315360000000 where state = 'queued' and kind = ?1";
        let start = Instant::now();
        while world.server.app.db.write(|t| Ok(t.execute(sql, [kind.name])?)).await.unwrap() == 0 {
            assert!(start.elapsed() < Duration::from_secs(5), "{} never waits", kind.name);
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    };
    world.ask(SALT).await;
    world.until_reason("nothing").await;
    ahead(&SEARCH).await;
    world.programs(|programs| programs.releases.push(known("Good one", 'a')));
    world.server.app.jobs.wake();
    world.until_downloading('a').await;

    let torrents = world.programs(|programs| mem::take(&mut programs.torrents));
    world.until("(select doubt_at is not null from download)").await;
    world.change("update download set doubt_at = doubt_at + 315360000000").await;
    world.until("(select doubt_at <= seen_at from download)").await;

    // It is still looked at as long as it is not back.
    ahead(&WATCH).await;
    world.programs(|programs| {
        programs.torrents = torrents;
        programs.finish('a');
    });
    world.server.app.jobs.wake();
    world.until_state("done").await;

    // The same for one that nobody wants, and that is not there any more.
    world.programs(|programs| programs.torrents.clear());
    let key = json!({ "key": hash('a'), "remove_files": true });
    world.change("delete from item").await;
    world.post(&format!("/requests/{}/next", world.first().await["id"]), key).await;
    world.change("update download set doubt_at = seen_at + 315360000000").await;
    world.until("(select doubt_at < seen_at + 60000 from download)").await;
}

/// The others are looked at as often as before, and it goes once it can.
#[tokio::test]
async fn a_folder_that_cannot_be_removed_holds_nobody_back() {
    let world = World::with(&["prowlarr", "torbox"], vec![known("Good one", 'a')]).await;
    let id = world.ask(SALT).await;
    world.until_downloading('a').await;
    let place = world.server.dir.path().join("downloads/50");
    fs::create_dir_all(place.parent().unwrap()).unwrap();
    fs::write(&place, "not a folder").unwrap();
    world.post(&format!("/requests/{id}/refuse"), json!({})).await;
    let later = "update download set doubt_at = doubt_at - 660000";
    for _ in 0..5 {
        world.until("exists (select 1 from download where doubt_at > 0)").await;
        world.change(later).await;
        world.next_job().await;
    }
    assert_eq!(world.one::<i64>("select count(*) from job where error <> ''").await, 0);
    fs::remove_file(place).unwrap();
    world.change(later).await;
    world.until("not exists (select 1 from download)").await;
}

/// TorBox may need hours for the files. What an administrator says meanwhile is
/// what counts.
#[tokio::test]
async fn a_book_that_is_refused_while_its_files_come_stays_out_of_the_library() {
    let mut one = known("Good one", 'a');
    one.files.pop();
    let world = World::with(&["prowlarr", "torbox"], vec![one]).await;
    let id = world.ask(SALT).await;
    world.until_downloading('a').await;
    world.programs(|programs| {
        programs.held = "/file/50/0";
        programs.finish_item(50);
    });
    world.until_programs(|programs| programs.sent > 0).await;
    // Nothing takes the files away before they are whole.
    world.programs(|programs| programs.down.push("torbox"));
    world.post(&format!("/requests/{id}/refuse"), json!({})).await;
    world.programs(|programs| programs.held = "");
    let sql = "not exists (select 1 from job where state = 'running' and kind = 'request.shelve')";
    world.until(sql).await;
    assert_eq!(world.first().await["state"], "refused");
    assert_eq!(world.one::<i64>("select count(*) from item").await, 0);
}

/// The person reads why it waits, and not any more once it works on it for hours.
#[tokio::test]
async fn an_old_reason_is_gone_during_the_next_try() {
    let world = World::start(vec![known("Good one", 'a')]).await;
    let full = world.server.dir.path().join("full");
    fs::write(&full, "").unwrap();
    world.ask(SALT).await;
    world.until_downloading('a').await;
    world.programs(|programs| programs.finish('a'));
    world.until_reason("disk_full").await;
    fs::remove_file(full).unwrap();
    world.programs(|programs| programs.held = "torrents/files");
    world.next_job().await;
    world
        .until("exists (select 1 from job where state = 'running' and kind = 'request.shelve')")
        .await;
    world.until_reason("").await;
    let first = world.first().await;
    assert_eq!((&first["state"], &first["next_at"]), (&json!("shelving"), &Value::Null));
    world.programs(|programs| programs.held = "");
    world.until_state("done").await;
}

#[tokio::test]
async fn one_torrent_that_torbox_says_nothing_about_holds_no_other_back() {
    // The best one is the one that came last.
    let world = World::with(&["prowlarr", "torbox"], vec![known("Good 3", 'a')]).await;
    let first = world.ask("B0BOOK0001").await;
    world.until_downloading('a').await;
    world.programs(|programs| programs.releases.push(known("Good 2", 'b')));
    let second = world.ask("B0BOOK0002").await;
    world.until_downloading('b').await;
    world.programs(|programs| {
        programs.broken = 50;
        programs.finish_item(50);
        programs.finish_item(51);
    });
    world.until(&format!("(select state = 'done' from request where id = {second})")).await;
    world.until(&format!("(select reason = 'service' from request where id = {first})")).await;
    let (_, mine) = world.listener(Method::GET, "/requests", Value::Null).await;
    assert_eq!(mine["items"][1]["state"], "downloading");
    // Nor does it when nobody wants it any more. The next one gets the free number.
    world.until("(select count(*) = 1 from download)").await;
    world.post(&format!("/requests/{first}/refuse"), json!({})).await;
    world.programs(|programs| programs.releases.push(known("Good 1", 'c')));
    let third = world.ask("B0BOOK0003").await;
    world.until_downloading('c').await;
    world.programs(|programs| programs.finish_item(51));
    world.until(&format!("(select state = 'done' from request where id = {third})")).await;
    world.until("(select count(*) = 1 from download)").await;
    world.programs(|programs| programs.broken = 0);
    world.until("not exists (select 1 from download)").await;
}

/// The owner gave their own torrent our category by mistake, before the request.
#[tokio::test]
async fn what_was_there_before_is_used_and_never_removed() {
    for (state, progress, remove_files) in [("downloading", 0.4, false), ("stalledUP", 1.0, true)] {
        let world = World::start(vec![known("Good one", 'a')]).await;
        let place = "/downloads/My shares";
        let theirs = json!({ "hash": hash('a'), "category": "chapiton", "state": state,
            "progress": progress, "size": 4000, "eta": 90, "save_path": place });
        world.programs(|programs| programs.torrents.push(theirs.clone()));
        let id = world.ask(SALT).await;
        world.until("exists (select 1 from download where folder <> '')").await;
        let other = json!({ "key": hash('a'), "remove_files": remove_files });
        world.post(&format!("/requests/{id}/next"), other).await;
        world.until("not exists (select 1 from download)").await;
        world.programs(|programs| {
            assert_eq!(programs.torrents, [theirs]);
            assert_eq!(programs.count("qbittorrent"), 0, "{:?}", programs.done);
        });
        let (_, kept) = world.admin(Method::GET, "/requests/files", Value::Null).await;
        let kept = &kept["items"][0];
        assert_eq!((&kept["folder"], &kept["reason"]), (&json!(place), &json!("shared")));
    }
}

#[tokio::test]
async fn a_stop_after_each_step_goes_on_from_there() {
    let world = World::start(vec![known("Good one", 'a')]).await;
    world.ask(SALT).await;
    world.until_state("downloading").await;
    // Every job is lost, at each state.
    let lose = "delete from job where state = 'queued'";
    world.change(lose).await;
    world.programs(|programs| programs.finish('a'));
    world.until_state("done").await;

    // The book is there, and the request does not know it yet.
    world.change("update request set state = 'shelving', item_id = null; delete from job").await;
    world.until_state("done").await;
    assert_eq!(world.one::<i64>("select count(*) from item").await, 1);
    assert!(world.first().await["item"].is_i64());

    // The whole download is there, and the request does not know it yet.
    world
        .change(
            "delete from item; delete from job; update download set state = 'starting';
             update request set state = 'searching'",
        )
        .await;
    world.programs(|programs| programs.releases[0].title = "Good one, again");
    world.until_state("done").await;
    assert_eq!(world.one::<i64>("select count(*) from item").await, 1);
    assert_eq!(world.programs(|programs| programs.torrents.len()), 1);
}

#[tokio::test]
async fn what_crashes_three_times_waits_for_a_person() {
    let world = World::start(vec![known("Good one", 'a')]).await;
    let panics = world.server.dir.path().join("panics");
    fs::write(&panics, "").unwrap();
    let id = world.ask(SALT).await;
    world.until_state("downloading").await;
    world.programs(|programs| programs.finish('a'));
    world.until_state("stopped").await;
    assert_eq!(world.first().await["reason"], "failed");
    assert_eq!(world.one::<i64>("select attempts from job where state = 'failed'").await, 3);
    fs::remove_file(panics).unwrap();
    // Nobody doubts that it is the book: there is nothing to say about it.
    let path = format!("/requests/{id}/confirm");
    let (status, _) = world.admin(Method::POST, &path, world.seen().await).await;
    assert_eq!(
        (status, world.one("select trusted from download").await),
        (StatusCode::CONFLICT, 0)
    );
    world.post(&format!("/requests/{id}/retry"), Value::Null).await;
    world.until_state("done").await;
    assert_eq!(world.adds(), 1);
}

#[tokio::test]
async fn a_look_that_fails_each_time_does_not_come_back_at_once() {
    let world = World::asleep(&["prowlarr", "qbittorrent"], vec![]).await;
    world
        .change(
            "insert into download (id, program, remote_id, release_key, title, state, seen_at,
                 moved_at, created_at)
             values (1, 'qbittorrent', 'x', 'x', 'Good one', 'active', 0, 0, 0)",
        )
        .await;
    let plan = async || {
        world.server.app.db.write(requests::plan).await.unwrap();
        let sql = "select run_at - created_at from job where state = 'queued'";
        world.one::<i64>(sql).await
    };
    assert_eq!(plan().await, 0);
    let failed = "update job set state = 'failed', finished_at = created_at";
    world.change(failed).await;
    assert_eq!(plan().await, HOUR);
}

#[tokio::test]
async fn a_folder_that_chapiton_does_not_see_is_named() {
    let world = World::start(vec![known("Good one", 'a')]).await;
    world.ask(SALT).await;
    world.until_state("downloading").await;
    // Its share is not mounted here.
    let disk = world.media.path().join("torrents");
    let away = world.server.dir.path().join("away/for/now");
    world.programs(|programs| {
        programs.disk.clone_from(&away);
        programs.finish('a');
    });
    // Folders that others share, with the same names and sizes in them.
    let other = world.media.path().to_owned();
    for folder in ["Salt", "torrents/Salt", "books/Salt"] {
        fs::create_dir_all(other.join(folder)).unwrap();
        fs::write(other.join(folder).join("1.mp3"), "A SOUND").unwrap();
        fs::write(other.join(folder).join("2.mp3"), "ANOTHER SOUND").unwrap();
    }
    world.until_reason("folder_not_found").await;
    let first = world.first().await;
    let folder = format!("/downloads/chapiton/{}", hash('a'));
    assert_eq!(
        (&first["state"], &first["detail"]),
        (&json!("shelving"), &json!({ "path": folder }))
    );
    assert_eq!(world.one::<i64>("select count(*) from item").await, 0);
    fs::remove_dir_all(&disk).unwrap();
    fs::rename(&away, &disk).unwrap();
    world.next_job().await;
    world.until_state("done").await;
    assert_eq!(world.adds(), 1);
}

#[tokio::test]
async fn a_torrent_that_somebody_removed_is_not_fetched_again_by_itself() {
    let world = World::start(vec![known("Good 1", 'a'), known("Good 2", 'b')]).await;
    let id = world.ask(SALT).await;
    world.until_downloading('a').await;
    world.programs(|programs| programs.torrents.clear());
    world.until("exists (select 1 from download where doubt_at is not null)").await;
    assert_eq!(world.first().await["state"], "downloading", "one answer proves nothing");
    world.change("update download set doubt_at = doubt_at - 3700000").await;
    world.until_state("stopped").await;
    assert_eq!(world.first().await["reason"], "gone");
    assert_eq!(world.adds(), 1);
    world.post(&format!("/requests/{id}/retry"), Value::Null).await;
    world.until_downloading('a').await;
    assert_eq!(world.one::<i64>("select count(*) from refused_release").await, 0);
}

#[tokio::test]
async fn an_error_of_qbittorrent_heals_by_itself() {
    let world = World::start(vec![known("Good one", 'a')]).await;
    world.ask(SALT).await;
    world.until_downloading('a').await;
    world.programs(|programs| programs.row(&hash('a'))["state"] = json!("error"));
    world.until("exists (select 1 from download where doubt_at is not null)").await;
    world.change("update download set doubt_at = doubt_at - 660000").await;
    world.until_state("stopped").await;
    assert_eq!(world.first().await["reason"], "download_failed");
    world.programs(|programs| programs.finish('a'));
    world.until_state("done").await;
    assert_eq!(world.programs(|programs| programs.count("qbittorrent delete")), 0);
}

#[tokio::test]
async fn a_download_that_failed_in_torbox_is_followed_by_the_next_one() {
    let world =
        World::with(&["prowlarr", "torbox"], vec![known("Good 1", 'a'), known("Good 2", 'b')])
            .await;
    world.ask(SALT).await;
    world.until_downloading('a').await;
    world.programs(|programs| programs.item(50)["download_state"] = json!("failed (no seeds)"));
    world.until("exists (select 1 from download where doubt_at is not null)").await;
    world.change("update download set doubt_at = doubt_at - 660000").await;
    world.until_downloading('b').await;
    world.until("(select count(*) = 1 from download)").await;
    assert_eq!(world.programs(|programs| programs.count("torbox delete 50")), 1);
    assert_eq!(world.one::<String>("select reason from refused_release").await, "failed");
}

// -------------------------------------------------- Books that are there

/// Another edition, without a number, and with a shorter title.
async fn by_hand(world: &World) {
    let book = Metadata {
        title: "The Salt Road".to_owned(),
        authors: vec!["FIELDS, Ada".to_owned()],
        ..Metadata::default()
    };
    let write = world.server.app.db.write(move |t| {
        let sql = "insert into item (library_id, title, sort_title, duration_ms, added_at)
             values (1, '', '', 5401000, 0) returning id";
        let item = t.query_row(sql, [], |row| row.get(0))?;
        metadata::write(t, item, &book)
    });
    write.await.unwrap();
}

#[tokio::test]
async fn a_book_that_came_by_hand_is_not_fetched() {
    // While nobody has it.
    let world = World::start(vec![]).await;
    world.ask(SALT).await;
    world.until_reason("nothing").await;
    by_hand(&world).await;
    world.next_job().await;
    world.until_state("done").await;
    assert!(world.first().await["item"].is_i64());

    // During its download: what came is let go, and still serves others.
    let world = World::start(vec![known("Good one", 'a')]).await;
    world.ask(SALT).await;
    world.until_downloading('a').await;
    by_hand(&world).await;
    world.programs(|programs| programs.finish('a'));
    world.until_state("done").await;
    assert_eq!(world.one::<i64>("select count(*) from item").await, 1);
    assert_eq!(world.programs(|programs| programs.count("qbittorrent delete")), 0);

    // A book whose files are missing may be asked for.
    let world = World::start(vec![known("Good one", 'a')]).await;
    by_hand(&world).await;
    let ask = json!({ "asin": SALT });
    let (status, body) = world.listener(Method::POST, "/requests", ask.clone()).await;
    assert_eq!((status, &body["request"]), (StatusCode::OK, &Value::Null));
    world.change("update item set missing_at = 1").await;
    let (status, body) = world.listener(Method::POST, "/requests", ask).await;
    assert_eq!((status, &body["item"]), (StatusCode::CREATED, &Value::Null));
}

#[tokio::test]
async fn a_book_that_was_lost_is_asked_for_again() {
    let world = World::start(vec![known("Good one", 'a')]).await;
    let id = world.ask(SALT).await;
    world.until_state("downloading").await;
    world.programs(|programs| programs.finish('a'));
    world.until_state("done").await;
    world.change("update item set missing_at = 1").await;
    let (status, body) = world.admin(Method::POST, "/requests", json!({ "asin": SALT })).await;
    assert_eq!((status, &body["request"]["id"]), (StatusCode::CREATED, &json!(id)));
    world.until_state("done").await;
    // qBittorrent has it still.
    assert_eq!(world.programs(|programs| programs.torrents.len()), 1);
    assert_eq!(world.one::<i64>("select count(*) from kept_files").await, 0);
    // Whoever had it before did not ask again: it would count for them.
    assert_eq!(world.one::<i64>("select count(*) from request_person").await, 1);
}

#[tokio::test]
async fn the_wrong_book_of_the_library_is_replaced() {
    let world = World::start(vec![known("Good 1", 'a'), known("Good 2", 'b')]).await;
    let id = world.ask(SALT).await;
    world.until_downloading('a').await;
    world.programs(|programs| programs.finish('a'));
    world.until_state("done").await;
    let all = json!({ "key": hash('a'), "remove_files": true });
    let path = format!("/requests/{id}/next");
    let (status, _) = world.admin(Method::POST, &path, all.clone()).await;
    assert_eq!(status, StatusCode::CONFLICT, "its book is in the library");
    world.change("delete from item").await;
    world.post(&path, all.clone()).await;
    world.until_downloading('b').await;
    // The administrator said that nobody needs these files.
    world.until("(select count(*) = 1 from download)").await;
    let removed = format!("qbittorrent delete {} true", hash('a'));
    assert_eq!(world.programs(|programs| programs.count(&removed)), 1);
    assert_eq!(world.one::<String>("select reason from refused_release").await, "administrator");
    // The page of another administrator still shows the first one.
    let (status, _) = world.admin(Method::POST, &path, all).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let removals = world.programs(|programs| programs.count("qbittorrent delete"));
    assert_eq!((removals, world.first().await["state"].as_str()), (1, Some("downloading")));
    world.post(&path, world.seen().await).await;
    world.until_reason("nothing").await;
    let (status, _) = world.admin(Method::POST, &path, world.seen().await).await;
    assert_eq!(status, StatusCode::CONFLICT, "nothing is there");
}

/// A backup from just before a program was told to remove something. Only the
/// content that the restore replaces knew whether somebody asked for it again.
#[tokio::test]
async fn a_restore_never_removes_what_was_leaving_in_the_backup() {
    for (program, is_whole) in [("qbittorrent", true), ("qbittorrent", false), ("torbox", false)] {
        let mut world = World::with(&["prowlarr", program], vec![known("Good 1", 'a')]).await;
        let id = world.ask(SALT).await;
        world.until_downloading('a').await;
        let folder = if program == "torbox" {
            world.server.dir.path().join("downloads/50")
        } else {
            world.media.path().join("torrents/chapiton").join(hash('a'))
        };
        if is_whole {
            world.programs(|programs| programs.finish('a'));
            world.until_state("done").await;
            world.change("delete from item").await;
        } else {
            fs::create_dir_all(folder.join("Salt")).unwrap();
            fs::write(folder.join("Salt/1.mp3"), "a sound").unwrap();
        }
        world.programs(|programs| programs.down = vec![program]);
        if is_whole {
            let wrong = json!({ "key": hash('a'), "remove_files": true });
            world.post(&format!("/requests/{id}/next"), wrong).await;
        } else {
            world.post(&format!("/requests/{id}/refuse"), json!({})).await;
        }
        world.change("update download set doubt_at = 5").await;
        let name = world.back_up().await;
        world.restore(&name).await;
        world.programs(|programs| programs.down.clear());
        world.until("not exists (select 1 from download)").await;

        assert_eq!(fs::read_to_string(folder.join("Salt/1.mp3")).unwrap(), "a sound", "{program}");
        let removals = world.programs(|programs| programs.count(&format!("{program} delete")));
        assert_eq!(removals, 0, "{program}");
        let (_, kept) = world.admin(Method::GET, "/requests/files", Value::Null).await;
        let (line, own) = (&kept["items"][0], format!("/downloads/chapiton/{}", hash('a')));
        let (_, settings) = world.admin(Method::GET, "/requests/settings", Value::Null).await;
        assert_eq!(settings["permissions_taken_back"], false, "there was none");
        let place = if program == "torbox" { folder.to_str().unwrap() } else { &own };
        assert_eq!((&line["folder"], &line["reason"]), (&json!(place), &json!("shared")));
        assert_eq!(
            (&line["title"], kept["items"].as_array().unwrap().len()),
            (&json!("Good 1"), 1)
        );

        // The same with the server stopped.
        let data = world.restore_by_command(&name, false);
        let restored = Db::connect(&data.path().join("chapiton.db")).unwrap();
        let sql = "select stays and doubt_at is null from download where state = 'leaving'";
        assert!(restored.query_row(sql, [], |row| row.get::<_, bool>(0)).unwrap());
    }
}

/// The other systems only say it when a book comes.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_settings_say_which_folder_refuses_books() {
    use std::os::unix::fs::PermissionsExt;

    let world = World::start(Vec::new()).await;
    let shown = async || {
        let (_, settings) = world.admin(Method::GET, "/requests/settings", Value::Null).await;
        settings["folders"][0].clone()
    };
    let folder = shown().await;
    assert_eq!(folder["read_only"], false);
    let path = Path::new(folder["path"].as_str().unwrap());
    let before = fs::read_dir(path).unwrap().count();
    let allow = |mode| fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    allow(0o500);
    assert_eq!(shown().await["read_only"], true);
    let (_, saved) = world.admin(Method::PUT, "/requests/settings", json!({})).await;
    allow(0o700);
    assert_eq!(saved["folders"][0]["read_only"], true);
    assert_eq!(fs::read_dir(path).unwrap().count(), before, "something was left there");
}

/// Its owner can lose their account for ever. Only the content that the restore
/// replaces knew whether the permission still stood.
#[tokio::test]
async fn a_restore_gives_no_permission_to_send_a_private_torrent_to_torbox() {
    let orders = [&["torbox"][..], &["torbox", "qbittorrent"], &["qbittorrent", "torbox"]];
    for (programs, by_command) in orders.iter().flat_map(|one| [(*one, false), (*one, true)]) {
        let mut private = known("Good one", 'a');
        private.indexer = 2;
        let mut world = World::with(&ALL_PROGRAMS, vec![private]).await;
        world.rule("Quiet Pier", may_have_private(&["torbox"])).await;
        world.admin(Method::PUT, "/requests/settings", json!({ "max_waiting": 7 })).await;
        world.programs(|programs| programs.down = vec!["torbox add"]);
        world.ask(SALT).await;
        world.until_reason("service").await;
        world.rule("Quiet Pier", may_have_private(programs)).await;
        let name = world.back_up().await;

        world.rule("Quiet Pier", json!({ "programs": programs })).await;
        world.change("delete from download; delete from request; delete from job").await;
        let asked = world.programs(|programs| programs.count("torbox add"));
        if by_command {
            world.server = Server::on(world.restore_by_command(&name, false), "chapiton.db");
            only_ask(&world.server, &world.address);
            world.wake_up();
            world.sign_in().await;
        } else {
            world.restore(&name).await;
        }
        world.programs(|programs| programs.down.clear());
        world.next_job().await;
        if programs.contains(&"qbittorrent") {
            world.until_downloading('a').await;
            assert_eq!(world.first().await["download"]["program"], "qbittorrent");
        } else {
            world.until("(select detail like '%private_torrent%' from request)").await;
        }
        assert_eq!(world.programs(|programs| programs.count("torbox add")), asked);

        // The rest of what was chosen is still there, and the page says it.
        let chosen = &world.trackers().await[1];
        assert_eq!((&chosen["programs"], &chosen["chosen"]), (&json!(programs), &json!(true)));
        assert_eq!(chosen["private_to_torbox"], false);
        let shown = async || world.admin(Method::GET, "/requests/settings", Value::Null).await.1;
        let settings = shown().await;
        let is_said = |settings: &Value| settings["permissions_taken_back"].clone();
        assert_eq!((&settings["max_waiting"], is_said(&settings)), (&json!(7), json!(true)));
        // Until they are saved once.
        let new = json!({ "max_waiting": 7 });
        let (_, saved) = world.admin(Method::PUT, "/requests/settings", new).await;
        assert_eq!((is_said(&saved), is_said(&shown().await)), (json!(false), json!(false)));
    }
}

#[tokio::test]
async fn what_torbox_has_is_only_followed_after_a_restore() {
    let mut private = known("Good one", 'a');
    private.indexer = 2;
    let mut world = World::with(&ALL_PROGRAMS, vec![private]).await;
    world.rule("Quiet Pier", may_have_private(&["torbox", "qbittorrent"])).await;
    world.ask(SALT).await;
    world.until_downloading('a').await;
    let name = world.back_up().await;
    world.restore(&name).await;
    world.programs(|programs| programs.finish_item(50));
    world.until_state("done").await;
    assert_eq!((world.programs(|programs| programs.count("torbox add")), world.adds()), (1, 1));
}

// --------------------------------------------------------------- People

#[tokio::test]
async fn two_people_at_the_same_second_make_one_download() {
    let world = World::start(vec![known("Good one", 'a')]).await;
    let ask = |token| world.call(token, Method::POST, "/requests", json!({ "asin": SALT }));
    let (admin, listener) = (world.server.admin.as_str(), world.server.listener.as_str());
    let (a, b, c, d) = tokio::join!(ask(admin), ask(listener), ask(admin), ask(listener));
    let answers = [a, b, c, d];
    assert!(answers.iter().all(|(_, body)| body["request"]["id"] == 1), "{answers:?}");
    let created = answers.iter().filter(|(status, _)| *status == StatusCode::CREATED).count();
    assert_eq!(created, 1);
    // Another edition is the same wish.
    assert_eq!(world.ask(SALT_AGAIN).await, 1);
    world.until_state("downloading").await;
    assert_eq!(world.first().await["people"].as_array().unwrap().len(), 2);
    world.programs(|programs| programs.finish('a'));
    world.until_state("done").await;
    assert_eq!(world.adds(), 1);
}

#[tokio::test]
async fn a_request_that_is_taken_back_ends_with_the_last_person() {
    let world = World::start(vec![]).await;
    let id = world.ask(SALT).await;
    let path = format!("/requests/{id}");
    world.until_reason("nothing").await;
    let (status, _) = world.admin(Method::DELETE, &path, Value::Null).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "it is not theirs");
    world.admin(Method::POST, "/requests", json!({ "asin": SALT })).await;
    let (status, _) = world.listener(Method::DELETE, &path, Value::Null).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(world.first().await["state"], "searching", "the other one still waits");
    let (status, _) = world.admin(Method::DELETE, &path, Value::Null).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(world.first().await, Value::Null);
    world.an_hour_passes().await;
    world.until("not exists (select 1 from request)").await;
    // Nobody looked for one that an administrator did not accept yet.
    world.admin(Method::PUT, "/requests/settings", json!({ "must_accept": true })).await;
    let id = world.ask(SALT).await;
    world.take_back(id).await;
    assert_eq!(world.one::<i64>("select count(*) from request").await, 0);
}

#[tokio::test]
async fn a_book_that_is_on_its_way_cannot_be_taken_back() {
    let world = World::start(vec![known("Good one", 'a')]).await;
    world.admin(Method::PUT, "/requests/settings", json!({ "max_waiting": 1 })).await;
    let full = world.server.dir.path().join("full");
    fs::write(&full, "").unwrap();
    let id = world.ask(SALT).await;
    let path = format!("/requests/{id}");
    // Another person asks for the same book. It counts for both.
    world.admin(Method::POST, "/requests", json!({ "asin": SALT })).await;
    let cannot = async |step: &str| {
        for token in [&world.server.listener, &world.server.admin] {
            let (status, body) = world.call(token, Method::DELETE, &path, Value::Null).await;
            assert_eq!((status, &body["reason"]), (StatusCode::CONFLICT, &json!("on_its_way")));
            let other = json!({ "asin": "B0BOOK0001" });
            let (status, body) = world.call(token, Method::POST, "/requests", other).await;
            assert_eq!((status, &body["reason"]), (StatusCode::CONFLICT, &json!("too_many")));
            let (_, mine) = world.call(token, Method::GET, "/requests", Value::Null).await;
            assert_eq!(mine["items"][0]["state"], step);
        }
    };
    world.until_state("downloading").await;
    cannot("downloading").await;
    world.programs(|programs| programs.finish('a'));
    world.until_reason("disk_full").await;
    cannot("shelving").await;
    world.change("update request set failures = 28").await;
    world.next_job().await;
    world.until_state("stopped").await;
    cannot("stopped").await;

    // An administrator ends it, or it comes to its end. It counts no more.
    let (status, _) = world.admin(Method::POST, &format!("{path}/refuse"), json!({})).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = world.listener(Method::DELETE, &path, Value::Null).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = world.admin(Method::POST, &format!("{path}/accept"), Value::Null).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    fs::remove_file(full).unwrap();
    world.until_state("done").await;
    let (status, _) = world.admin(Method::DELETE, &path, Value::Null).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(world.one::<i64>("select count(*) from request").await, 1, "the book remains");
}

#[tokio::test]
async fn nobody_goes_around_the_limit() {
    let world = World::start(vec![]).await;
    world.admin(Method::PUT, "/requests/settings", json!({ "max_waiting": 2 })).await;
    let ask = async |asin: &str| {
        world.listener(Method::POST, "/requests", json!({ "asin": asin })).await.0
    };
    // From several devices at the same second.
    let (a, b, c, d) =
        tokio::join!(ask("B0BOOK0001"), ask("B0BOOK0002"), ask("B0BOOK0003"), ask("B0BOOK0004"));
    let created = [a, b, c, d].iter().filter(|status| **status == StatusCode::CREATED).count();
    assert_eq!(created, 2);
    assert_eq!(world.one::<i64>("select count(*) from request").await, 2);

    // With the request of somebody else.
    world.admin(Method::POST, "/requests", json!({ "asin": "B0BOOK0005" })).await;
    assert_eq!(ask("B0BOOK0005").await, StatusCode::CONFLICT);

    // After a refusal, that an administrator takes back.
    let first = world.one::<i64>("select min(request_id) from request_person").await;
    world.post(&format!("/requests/{first}/refuse"), json!({})).await;
    assert_eq!(world.refusal("B0BOOK0005").await, "too_often");
    world.an_hour_passes().await;
    assert_eq!(ask("B0BOOK0005").await, StatusCode::OK);
    world.post(&format!("/requests/{first}/accept"), Value::Null).await;
    let asin: String = world.one(&format!("select asin from request where id = {first}")).await;
    assert_eq!(ask(&asin).await, StatusCode::OK, "it is theirs already");
    assert_eq!(ask("B0BOOK0006").await, StatusCode::CONFLICT);
}

#[tokio::test]
async fn nothing_is_looked_for_once_the_account_is_gone() {
    let world = World::start(vec![]).await;
    world.ask(SALT).await;
    world.until_reason("nothing").await;
    world.change("delete from user where id = 2").await;
    world.programs(|programs| programs.releases.push(known("Good one", 'a')));
    world.next_job().await;
    world.until("not exists (select 1 from request)").await;
    assert_eq!(world.adds(), 0);
}

#[tokio::test]
async fn a_request_that_is_taken_back_while_its_download_starts_leaves_nothing() {
    for (services, held) in [
        (["prowlarr", "qbittorrent"], "torrents/add"),
        (["prowlarr", "torbox"], "torrents/createtorrent"),
    ] {
        let world = World::with(&services, vec![known("Good one", 'a')]).await;
        world.programs(|programs| programs.held = held);
        let id = world.ask(SALT).await;
        world.until_programs(|programs| !programs.done.is_empty()).await;
        world.listener(Method::DELETE, &format!("/requests/{id}"), Value::Null).await;
        assert_eq!(world.first().await, Value::Null);
        world.programs(|programs| programs.held = "");
        world.until("not exists (select 1 from download)").await;
        world.programs(|programs| {
            assert!(programs.torrents.is_empty() && programs.items.is_empty(), "{held}");
        });
    }
}

#[tokio::test]
async fn what_two_requests_need_stays_for_the_second_one() {
    // Both books are in the same torrent. The second time a site gave its file,
    // which tells one more number than a magnet.
    for more in ["".to_owned(), format!("-{}", hash('9'))] {
        let world = World::start(vec![known("Good one", 'a')]).await;
        let first = world.ask("B0BOOK0001").await;
        let second = world.ask("B0BOOK0002").await;
        world.until("(select count(*) = 2 from download where state = 'active')").await;
        let sql = "update download set remote_id = remote_id || ";
        world.change(&format!("{sql}'{more}' where request_id = {second}")).await;
        world.post(&format!("/requests/{first}/refuse"), json!({})).await;
        world.until("(select count(*) = 1 from download)").await;
        assert_eq!(world.programs(|programs| programs.count("qbittorrent delete")), 0, "{more}");
        world.programs(|programs| programs.finish('a'));
        world.until(&format!("(select state = 'done' from request where id = {second})")).await;
    }
}

#[tokio::test]
async fn a_person_sees_their_own_requests_and_nobody_else() {
    let world = World::start(vec![]).await;
    let mine = world.ask("B0BOOK0001").await;
    world.admin(Method::POST, "/requests", json!({ "asin": "B0BOOK0002" })).await;
    let (_, list) = world.listener(Method::GET, "/requests", Value::Null).await;
    let ids: Vec<_> = list["items"].as_array().unwrap().iter().map(|one| &one["id"]).collect();
    assert_eq!(ids, [&json!(mine)]);
    let asked = "/requests/asked?asins=B0BOOK0002,B0BOOK0001,B0BOOK0003,x";
    let (_, mut asked) = world.listener(Method::GET, asked, Value::Null).await;
    asked.as_array_mut().unwrap().sort_by_key(|one| one["asin"].to_string());
    assert_eq!(
        asked,
        json!([
            { "asin": "B0BOOK0001", "state": "searching", "mine": true },
            { "asin": "B0BOOK0002", "state": "searching", "mine": false },
        ])
    );
    let many = format!("/requests/asked?asins={}", ["B0BOOK0002"; 51].join(","));
    let (status, _) = world.listener(Method::GET, &many, Value::Null).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let said = world.said.lock().unwrap().clone();
    assert!(!said.contains("people") && !said.contains("\"admin\""), "{said}");

    for (method, path) in [
        (Method::GET, "/requests/all"),
        (Method::POST, "/requests/1/accept"),
        (Method::POST, "/requests/1/refuse"),
        (Method::POST, "/requests/1/retry"),
        (Method::POST, "/requests/1/next"),
        (Method::POST, "/requests/1/confirm"),
        (Method::GET, "/requests/1/releases"),
        (Method::POST, "/requests/1/releases"),
        (Method::GET, "/requests/settings"),
        (Method::PUT, "/requests/settings"),
        (Method::GET, "/requests/trackers"),
        (Method::PUT, "/requests/trackers"),
        (Method::GET, "/requests/files"),
        (Method::DELETE, "/requests/files/1"),
    ] {
        let (status, _) = world.listener(method.clone(), path, json!({})).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}");
        let (status, _) = world.call("nobody", method.clone(), path, json!({})).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {path}");
        if path.contains("/1/") {
            let body = json!({ "key": "a" });
            let has_key = ["releases", "next", "confirm"].iter().any(|end| path.ends_with(end));
            let body = if has_key { body } else { json!({}) };
            let path = path.replace("/1/", "/99/");
            let (status, _) = world.admin(method, &path, body).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        }
    }
}

/// Nobody waits for ever without an administrator who knows it.
#[tokio::test]
async fn what_stands_still_is_for_an_administrator() {
    // The program was taken away. The person cannot even take their request back.
    let world = World::start(vec![known("Good one", 'a')]).await;
    let id = world.ask(SALT).await;
    world.until_downloading('a').await;
    world.admin(Method::DELETE, "/services/qbittorrent", Value::Null).await;
    world.until_reason("service").await;
    assert!(world.to_do().await.is_empty());
    world.a_day_passes().await;
    let one = &world.to_do().await[0];
    assert_eq!((&one["state"], &one["reason"]), (&json!("downloading"), &json!("service")));
    assert_eq!(one["detail"], json!({ "service": "qbittorrent", "problem": "not_set" }));
    // Another program has it once somebody says so.
    world.set("torbox").await;
    world.post(&format!("/requests/{id}/retry"), Value::Null).await;
    world
        .until("exists (select 1 from download where state = 'active' and program = 'torbox')")
        .await;
    assert!(world.to_do().await.is_empty());
    world.until("(select count(*) = 1 from download)").await;

    // It never has its turn.
    let world = World::start(vec![known("Good one", 'a')]).await;
    let id = world.ask(SALT).await;
    world.until_downloading('a').await;
    world.programs(|programs| programs.row(&hash('a'))["state"] = json!("queuedDL"));
    world.until_reason("queued").await;
    assert!(world.to_do().await.is_empty());
    world.a_day_passes().await;
    world.change("update download set moved_at = 0, seen_at = 0").await;
    world.until("(select moved_at > 0 from download)").await;
    let one = &world.to_do().await[0];
    assert_eq!((&one["state"], &one["reason"]), (&json!("downloading"), &json!("queued")));
    // Then it has.
    world.programs(|programs| {
        let row = programs.row(&hash('a'));
        (row["state"], row["progress"]) = (json!("downloading"), json!(0.5));
    });
    world.until_reason("").await;
    assert!(world.to_do().await.is_empty());
    world.a_day_passes().await;
    assert_eq!(world.to_do().await.len(), 1);
    world.post(&format!("/requests/{id}/refuse"), json!({})).await;
    assert!(world.to_do().await.is_empty());

    // Nothing is found, or nobody can look for it.
    for (down, reason) in [("", "nothing"), ("prowlarr", "service")] {
        let world = World::start(vec![]).await;
        world.programs(|programs| programs.down.push(down));
        let id = world.ask(SALT).await;
        world.until_reason(reason).await;
        assert!(world.to_do().await.is_empty());
        world.a_day_passes().await;
        world.next_job().await;
        world.until("not exists (select 1 from job where state = 'running')").await;
        assert_eq!(world.to_do().await[0]["reason"], reason);
        world.post(&format!("/requests/{id}/retry"), Value::Null).await;
        world.until_reason(reason).await;
        assert!(world.to_do().await.is_empty());
        // The clock was ahead when it was written.
        world.change("update request set moved_at = moved_at + 315360000000").await;
        assert_eq!(world.to_do().await.len(), 1);
    }
}

/// The library cannot take it, or its files are not where they should be.
#[tokio::test]
async fn a_book_that_never_reaches_the_library_is_for_an_administrator() {
    let world = World::start(vec![known("Good one", 'a')]).await;
    let id = world.ask(SALT).await;
    world.until_downloading('a').await;
    world.programs(|programs| {
        programs.finish('a');
        programs.down.push("qbittorrent");
    });
    world.until_reason("service").await;
    assert!(world.to_do().await.is_empty());
    world.a_day_passes().await;
    assert_eq!(world.to_do().await.len(), 1);
    world.programs(|programs| programs.down.clear());
    world.post(&format!("/requests/{id}/retry"), Value::Null).await;
    world.until_state("done").await;
    world.a_day_passes().await;
    assert!(world.to_do().await.is_empty());
}

/// Only one of them comes in at a time, and a scan may keep that place.
#[tokio::test]
async fn a_book_that_waits_for_its_turn_too_long_is_for_an_administrator() {
    let world = World::start(vec![known("Good one", 'a')]).await;
    world.programs(|programs| programs.held = "torrents/files");
    world.ask(SALT).await;
    world.until_downloading('a').await;
    world.programs(|programs| programs.finish('a'));
    let is = |asin, state| format!("(select state = '{state}' from request where asin = '{asin}')");
    world.until(&is(SALT, "shelving")).await;
    world.until_programs(|programs| programs.is_waiting).await;
    world.ask(ATLAS).await;
    world.until(&is(ATLAS, "shelving")).await;
    assert!(world.to_do().await.is_empty());
    world.a_day_passes().await;
    // The first one may need hours: a job works on it.
    let to_do = world.to_do().await;
    assert_eq!(to_do.len(), 1);
    assert_eq!((&to_do[0]["asin"], &to_do[0]["reason"]), (&json!(ATLAS), &json!("queued")));
    // A job that was cut waits for its turn like the others.
    let job = "select id from job where state = 'running' and kind = 'request.shelve'";
    let path = format!("/jobs/{}", world.one::<i64>(job).await);
    world.admin(Method::DELETE, &path, Value::Null).await;
    let key = |asin| format!("(select cast(id as text) from request where asin = '{asin}')");
    let is_job = |asin, state| {
        format!("exists (select 1 from job where state = '{state}' and key = {})", key(asin))
    };
    world.until(&is_job(ATLAS, "running")).await;
    world.until(&is_job(SALT, "queued")).await;
    let to_do = world.to_do().await;
    assert_eq!((to_do.len(), &to_do[0]["asin"]), (1, &json!(SALT)));
    world.programs(|programs| programs.held = "");
    world.until("(select count(*) = 2 from request where state = 'done')").await;
    world.a_day_passes().await;
    assert!(world.to_do().await.is_empty());
}

/// Trackers punish the person whose account searches all the time.
#[tokio::test]
async fn asking_and_taking_back_does_not_search_again() {
    let world = World::start(vec![]).await;
    world.admin(Method::PUT, "/requests/settings", json!({ "max_waiting": 1 })).await;
    // Each search has two queries.
    let queries = || world.programs(|programs| programs.queries.len());
    for _ in 0..60 {
        let id = world.ask(SALT).await;
        world.take_back(id).await;
    }
    let id = world.ask(SALT).await;
    world.until_reason("nothing").await;
    let before = world.first().await;
    for _ in 0..60 {
        world.take_back(id).await;
        assert_eq!(world.ask(SALT).await, id);
    }
    // Nor for another person, or another edition.
    world.take_back(id).await;
    let again = json!({ "asin": SALT_AGAIN });
    let (_, body) = world.admin(Method::POST, "/requests", again).await;
    assert_eq!(body["request"]["id"], id);
    let is_due = "state = 'running' or state = 'queued' and run_at <= created_at";
    world.until(&format!("not exists (select 1 from job where {is_due})")).await;
    let after = world.first().await;
    assert_eq!(
        (&after["reason"], &after["next_at"], &after["searches"]),
        (&before["reason"], &before["next_at"], &json!(1))
    );
    assert_eq!(queries(), 2);
    // It goes on at its date.
    world.change("update request set looked_at = 0").await;
    world.next_job().await;
    world.until("(select searches = 2 from request)").await;
    assert_eq!(queries(), 4);

    // One book after the other is the same.
    assert_eq!(world.refusal("B0BOOK0001").await, "too_often");
    world.an_hour_passes().await;
    let other = world.ask("B0BOOK0001").await;
    assert_eq!(world.refusal("B0BOOK0002").await, "too_many");
    world.take_back(other).await;
    assert_eq!(world.refusal("B0BOOK0002").await, "too_often");
    // The clock was ahead.
    world.change("update recent_ask set asked_at = asked_at + 315360000000").await;
    world.ask("B0BOOK0002").await;
}

/// Prowlarr did not answer, for a book that was refused meanwhile.
#[tokio::test]
async fn a_search_that_fails_says_nothing_about_a_refused_book() {
    let world = World::start(vec![]).await;
    world.programs(|programs| {
        programs.held = "/api/v1/indexer";
        programs.down.push("prowlarr");
    });
    let id = world.ask(SALT).await;
    world.until_programs(|programs| programs.is_waiting).await;
    world.post(&format!("/requests/{id}/refuse"), json!({ "word": "Not now." })).await;
    world.programs(|programs| programs.held = "");
    world.until("not exists (select 1 from job where state = 'running')").await;
    let first = world.first().await;
    assert_eq!((&first["reason"], &first["next_at"]), (&json!(""), &Value::Null));
}

/// It goes on with what was found, and with the program that did not answer.
#[tokio::test]
async fn a_book_that_is_wanted_again_goes_on_where_it_was() {
    let world = World::start(vec![known("Good one", 'a')]).await;
    // While it is looked for.
    world.programs(|programs| programs.held = "/api/v1/search");
    let id = world.ask(SALT).await;
    world.until("exists (select 1 from job where state = 'running')").await;
    world.take_back(id).await;
    assert_eq!(world.ask(SALT).await, id);
    world.programs(|programs| {
        programs.held = "";
        programs.down.push("qbittorrent");
    });
    world.until_reason("service").await;
    world.take_back(id).await;
    // Nobody sees it, and nothing goes on for nobody.
    world.programs(|programs| programs.down.clear());
    world.next_job().await;
    let search = "select 1 from job where kind = 'request.search'";
    world.until(&format!("not exists ({search} and state <> 'done')")).await;
    assert_eq!((world.adds(), world.first().await), (0, Value::Null));
    let searches = format!("select count(*) from ({search})");
    let before = world.one::<i64>(&searches).await;
    for path in ["/requests/all?to_do=true", "/requests/all?state=searching", "/requests"] {
        world.a_day_passes().await;
        let (_, all) = world.admin(Method::GET, path, Value::Null).await;
        assert_eq!(all["items"], json!([]), "{path}");
    }
    let path = format!("/requests/asked?asins={SALT}");
    assert_eq!(world.listener(Method::GET, &path, Value::Null).await.1, json!([]));
    for what in ["accept", "retry", "refuse"] {
        let path = format!("/requests/{id}/{what}");
        assert_eq!(world.admin(Method::POST, &path, json!({})).await.0, StatusCode::NOT_FOUND);
    }
    assert_eq!(world.one::<i64>(&searches).await, before);
    // Then somebody wants it. It waits for the same date.
    assert_eq!(world.ask(SALT).await, id);
    let date = "(select next_at from request)";
    world
        .until(&format!("exists ({search} and state = 'queued' and run_at + 1000 > {date})"))
        .await;
    assert_eq!(world.adds(), 0);
    world.next_job().await;
    world.until_downloading('a').await;
    assert_eq!(world.programs(|programs| programs.queries.len()), 1);

    // What a search finds while nobody wants it is not lost.
    let world = World::start(vec![]).await;
    world.programs(|programs| programs.held = "/api/v1/search");
    let id = world.ask(SALT).await;
    world.until("exists (select 1 from job where state = 'running')").await;
    world.take_back(id).await;
    world.programs(|programs| programs.held = "");
    world.until("not exists (select 1 from job where state = 'running')").await;
    assert_eq!(world.ask(SALT).await, id);
    world.until_reason("nothing").await;
    assert_eq!(world.programs(|programs| programs.queries.len()), 2);

    // Its job came while nobody wanted it, and nothing else wakes the queue up.
    let world = World::asleep(&["prowlarr", "qbittorrent"], vec![]).await;
    let id = world.ask(SALT).await;
    world.take_back(id).await;
    world.wake_up();
    world.until("not exists (select 1 from job where state in ('queued', 'running'))").await;
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(world.ask(SALT).await, id);
    world.until_reason("nothing").await;

    // One that stopped is still stopped.
    let world = World::start(vec![]).await;
    world.change("delete from library_folder").await;
    let id = world.ask(SALT).await;
    world.until_reason("no_folder").await;
    world.take_back(id).await;
    assert!(world.to_do().await.is_empty());
    assert_eq!(world.ask(SALT).await, id);
    assert_eq!(world.to_do().await[0]["reason"], "no_folder");
    // After the hour nothing remains of it, nor of who asked.
    world.take_back(id).await;
    world.an_hour_passes().await;
    let nothing = "not exists (select 1 from request) and not exists (select 1 from recent_ask)";
    world.until(nothing).await;
}

/// It may name them.
#[tokio::test]
async fn the_word_of_a_refusal_is_for_those_who_had_asked() {
    let world = World::start(vec![]).await;
    let id = world.ask(SALT).await;
    let path = |what: &str| format!("/requests/{id}/{what}");
    world.post(&path("refuse"), json!({ "word": "Not for you, Nina." })).await;
    let (admin, listener) = (&world.server.admin, &world.server.listener);
    let reads = async |token: &String| {
        // The answer, and the list.
        let ask = json!({ "asin": SALT });
        let (status, body) = world.call(token, Method::POST, "/requests", ask).await;
        assert_eq!((status, &body["request"]["state"]), (StatusCode::OK, &json!("refused")));
        let (_, mine) = world.call(token, Method::GET, "/requests", Value::Null).await;
        assert_eq!(mine["items"][0]["word"], body["request"]["word"]);
        body["request"]["word"].as_str().unwrap().to_owned()
    };
    // Another person, and the same one who asks anew.
    assert_eq!(
        (reads(admin).await, reads(listener).await),
        ("".into(), "Not for you, Nina.".into())
    );
    world.listener(Method::DELETE, &format!("/requests/{id}"), Value::Null).await;
    assert_eq!(reads(listener).await, "");
    // An administrator reads what they wrote, and may say something to everybody.
    assert_eq!(world.first().await["word"], "Not for you, Nina.");
    world.post(&path("refuse"), json!({ "word": "Not this year." })).await;
    assert_eq!(
        (reads(admin).await, reads(listener).await),
        ("Not this year.".into(), "Not this year.".into())
    );
}

#[tokio::test]
async fn an_administrator_accepts_and_refuses() {
    let world = World::start(vec![known("Good one", 'a')]).await;
    let rule = json!({ "must_accept": true, "max_waiting": 2 });
    let (status, settings) = world.admin(Method::PUT, "/requests/settings", rule).await;
    assert_eq!(status, StatusCode::OK);
    let folder = &settings["folders"][0];
    assert_eq!((&folder["id"], &folder["library"]), (&json!(7), &json!("Books")));
    assert_eq!((&settings["stalled_hours"], &settings["folder"]), (&json!(24), &Value::Null));

    let id = world.ask(SALT).await;
    assert_eq!(world.first().await["state"], "asked");
    assert_eq!(world.one::<i64>("select count(*) from job").await, 0);
    let path = |what: &str| format!("/requests/{id}/{what}");
    let (status, _) =
        world.admin(Method::POST, &path("refuse"), json!({ "word": "a".repeat(501) })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    world.post(&path("refuse"), json!({ "word": " It comes out next month. " })).await;
    // Asking again does not change the mind of the administrator.
    let (status, body) = world.listener(Method::POST, "/requests", json!({ "asin": SALT })).await;
    let request = &body["request"];
    assert_eq!(
        (status, &request["state"], &request["word"]),
        (StatusCode::OK, &json!("refused"), &json!("It comes out next month."))
    );
    let (status, _) = world.admin(Method::POST, &path("retry"), Value::Null).await;
    assert_eq!(status, StatusCode::CONFLICT);
    world.post(&path("accept"), Value::Null).await;
    world.until_state("downloading").await;
    assert_eq!(world.first().await["word"], "");
    let (status, _) = world.admin(Method::POST, &path("accept"), Value::Null).await;
    assert_eq!(status, StatusCode::CONFLICT);

    // During the download, too.
    world.post(&path("refuse"), json!({})).await;
    world.until("not exists (select 1 from download)").await;
    assert_eq!(world.first().await["state"], "refused");

    // What an administrator asks for needs nobody.
    world.admin(Method::POST, "/requests", json!({ "asin": "B0BOOK0009" })).await;
    world
        .until("exists (select 1 from request where asin = 'B0BOOK0009' and state <> 'asked')")
        .await;

    // Those that wait are counted, and a refused one does not wait.
    world.an_hour_passes().await;
    for (asin, expected) in [
        ("B0BOOK0001", StatusCode::CREATED),
        ("B0BOOK0002", StatusCode::CREATED),
        ("B0BOOK0003", StatusCode::CONFLICT),
        ("B0BOOK0001", StatusCode::OK),
        ("B0BOOK0009", StatusCode::CONFLICT),
    ] {
        let (status, _) = world.listener(Method::POST, "/requests", json!({ "asin": asin })).await;
        assert_eq!(status, expected, "{asin}");
    }
    let sql = "select count(*) from request where asin = 'B0BOOK0003'";
    assert_eq!(world.one::<i64>(sql).await, 0, "nothing stays of a request that is refused so");
    let (_, asked) = world.admin(Method::GET, "/requests/all?state=asked", Value::Null).await;
    assert_eq!(asked["items"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn a_library_without_a_folder_waits_for_one() {
    let world = World::start(vec![known("Good one", 'a')]).await;
    world.change("insert into library_folder values (8, 1, '/nowhere')").await;
    world.ask(SALT).await;
    world.until_reason("no_folder").await;
    assert_eq!((world.first().await["state"].clone(), world.adds()), (json!("stopped"), 0));
    let put = async |body| world.admin(Method::PUT, "/requests/settings", body).await.0;
    for wrong in [
        json!({ "folder": 9 }),
        json!({ "max_waiting": 0 }),
        json!({ "max_waiting": 1001 }),
        json!({ "stalled_hours": 0 }),
        json!({ "stalled_hours": 721 }),
    ] {
        assert_eq!(put(wrong.clone()).await, StatusCode::BAD_REQUEST, "{wrong}");
    }
    assert!(put(json!({ "folders": [] })).await.is_client_error());
    assert_eq!(world.first().await["state"], "stopped");
    assert_eq!(put(json!({ "folder": 7 })).await, StatusCode::OK);
    world.until_state("downloading").await;
}

#[tokio::test]
async fn a_wish_that_makes_no_sense_is_refused() {
    let world = World::with(&[], vec![]).await;
    let ask = async |body| world.listener(Method::POST, "/requests", body).await;
    let (status, body) = ask(json!({ "asin": SALT })).await;
    assert_eq!((status, &body["service"]), (StatusCode::BAD_GATEWAY, &json!("prowlarr")));
    world.set("prowlarr").await;
    let (status, body) = ask(json!({ "asin": SALT })).await;
    assert_eq!((status, &body["problem"]), (StatusCode::BAD_GATEWAY, &json!("not_set")));
    world.set("torbox").await;
    for asin in ["", "x", "../../../x", "B0SALT000é", "B0NOTHING0", &"A".repeat(100_000)] {
        let (status, _) = ask(json!({ "asin": asin })).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{:.20}", asin);
    }
    for body in [json!({}), json!({ "asin": 1 }), json!({ "asin": SALT, "title": "Mine" })] {
        assert!(ask(body.clone()).await.0.is_client_error(), "{body}");
    }
    world.programs(|programs| programs.down.push("audible"));
    assert_eq!(ask(json!({ "asin": SALT })).await.0, StatusCode::BAD_GATEWAY);
    assert_eq!(world.one::<i64>("select count(*) from request").await, 0);
    for path in ["/requests?after=1", "/requests?after=x:y", "/requests?limit=-1"] {
        let (status, _) = world.listener(Method::GET, path, Value::Null).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}");
    }
    let (status, _) = world.admin(Method::GET, "/requests/all?state=lost", Value::Null).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = world.listener(Method::DELETE, "/requests/1", Value::Null).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

// ---------------------------------------------------------------- Lists

#[tokio::test]
async fn a_long_list_comes_in_pages() {
    let world = World::with(&[], vec![]).await;
    // Many of the same moment, and numbers as after a restore.
    world
        .change(
            "with recursive n (i) as (select 1 union all select i + 1 from n where i < 25)
             insert into request (id, asin, title, match_key, metadata, state, created_at,
                 updated_at, moved_at)
             select 90000000000000 + i, 'A' || i, 'Title', 'title', '{}', 'stopped', i / 4, i / 5,
                 0 from n;
             insert into request_person select 2, id, created_at, 0 from request;
             insert into kept_files (id, title, folder, reason, created_at)
             select id, title, '/x', 'unused', 0 from request",
        )
        .await;
    let ids = |body: &Value| {
        let items = body["items"].as_array().unwrap();
        items.iter().map(|one| one["id"].as_i64().unwrap()).collect::<Vec<_>>()
    };
    for path in [
        "/requests",
        "/requests/all",
        "/requests/all?state=stopped",
        "/requests/all?to_do=true",
        "/requests/files",
    ] {
        let (mut seen, mut after) = (Vec::new(), String::new());
        loop {
            let sign = if path.contains('?') { '&' } else { '?' };
            let page = format!("{path}{sign}limit=7{after}");
            let token = &world.server;
            let token = if path == "/requests" { &token.listener } else { &token.admin };
            let (status, body) = world.call(token, Method::GET, &page, Value::Null).await;
            assert_eq!(status, StatusCode::OK, "{page} {body}");
            assert!(ids(&body).len() <= 7);
            seen.extend(ids(&body));
            let Some(next) = body["next"].as_str() else { break };
            after = format!("&after={next}");
        }
        let expected: Vec<_> = (1..=25).rev().map(|id| 90_000_000_000_000 + id).collect();
        assert_eq!(seen, expected, "{path}");
    }
}

/// The first version that was public had seven migrations.
#[tokio::test]
async fn a_database_of_the_first_public_version_keeps_its_requests() {
    let folder = TempDir::new().unwrap();
    let path = folder.path().join("chapiton.db");
    let mut old = Connection::open(&path).unwrap();
    db::migrate(&mut old, 7).unwrap();
    old.execute_batch(
        "insert into request (id, asin, title, author, match_key, duration_ms, metadata, state,
             reason, created_at, updated_at, moved_at)
         values (3, 'B0SALT0001', 'The Salt Road', 'Ada Fields', 'salt road', 5400000, '{}',
             'downloading', 'slow', 10, 20, 30);
         insert into download (id, request_id, program, remote_id, release_key, title, state,
             progress, folder, seen_at, moved_at, doubt_at, created_at)
         values (4, 3, 'qbittorrent', 'abc', 'def', 'Good one', 'active', 500, '/downloads/abc',
             40, 50, 60, 70),
             (5, null, 'torbox', '50', 'ghi', 'Good two', 'leaving', 0, '', 41, 51, null, 71);",
    )
    .unwrap();
    const REQUEST: &str = "select json_array(id, asin, title, author, match_key, duration_ms,
             metadata, state, reason, created_at, updated_at, moved_at) from request";
    const DOWNLOADS: &str = "select json_group_array(json_array(id, request_id, program, remote_id,
             release_key, title, state, progress, folder, seen_at, moved_at, doubt_at, created_at))
         from download";
    let read = |connection: &Connection| {
        [REQUEST, DOWNLOADS]
            .map(|sql| connection.query_row(sql, [], |row| row.get::<_, String>(0)).unwrap())
    };
    let before = read(&old);
    drop(old);

    let new = Db::connect(&path).unwrap();
    assert_eq!(read(&new), before);
    let version: u32 = new.pragma_query_value(None, "user_version", |row| row.get(0)).unwrap();
    assert_eq!(version, db::VERSION);
    // What the versions after it added says nothing about them yet.
    let sql = "select count(*) from download where stuck_at is null";
    assert_eq!(new.query_row(sql, [], |row| row.get::<_, i64>(0)).unwrap(), 2);
    let sql = "select count(*) from tracker_pause";
    assert_eq!(new.query_row(sql, [], |row| row.get::<_, i64>(0)).unwrap(), 0);
}

#[tokio::test]
async fn every_list_reads_an_index() {
    let world = World::with(&[], vec![]).await;
    for (sql, count, index) in [
        (MINE, 4, "request_person_by_date"),
        (ALL, 3, "request_by_date"),
        (BY_STATE, 4, "request_by_state"),
        (TO_DO, 6, "request_to_do"),
        (KEPT, 2, "INTEGER PRIMARY KEY"),
        (IN_LIBRARY, 3, "item_by_match"),
        (IN_REQUESTS, 3, "request_by_match"),
    ] {
        let read = world.server.app.db.read(move |c| {
            let mut statement = c.prepare(&format!("explain query plan {sql}"))?;
            let values = rusqlite::params_from_iter(std::iter::repeat_n(1, count));
            let rows = statement.query_map(values, |row| row.get(3))?;
            Ok(rows.collect::<rusqlite::Result<Vec<String>>>()?)
        });
        let plan = read.await.unwrap();
        assert!(plan[0].starts_with("SEARCH") && plan[0].contains(index), "{plan:?}");
        assert!(!plan.iter().any(|line| line.contains("SCAN")), "{plan:?}");
        // The rows of a title are few: they may be sorted.
        let is_sorted = !plan.iter().any(|line| line.contains("TEMP B-TREE"));
        assert!(is_sorted || index.ends_with("by_match"), "{plan:?}");
    }
}
