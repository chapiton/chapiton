//! What a scan finds, and above all what it never loses. The sounds are a few
//! kB of silence: other cases are made from them here.
#![allow(clippy::unwrap_used)]

mod common;

use std::{
    fs::{self, File},
    io::Read,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, SystemTime},
};

use axum::{
    body::{Body, Bytes},
    http::{Method, Request, StatusCode},
};
use chapiton::{
    Error, accounts,
    app::App,
    db::Db,
    http,
    jobs::{self, Kind, Rules, Stop, Task},
    metadata::{self, Metadata},
    scan::{self, walk::Walk},
};
use common::{ADMIN, LISTENER, Server};
use http_body_util::BodyExt;
use rusqlite::{Connection, OpenFlags, params};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::runtime::Builder;
use tower::ServiceExt;

const PLAIN: &[u8] = include_bytes!("fixtures/plain.mp3");
const VBR: &[u8] = include_bytes!("fixtures/vbr.mp3");
const M4B: &[u8] = include_bytes!("fixtures/chapters.m4b");
const FLAC: &[u8] = include_bytes!("fixtures/silence.flac");
const OPUS: &[u8] = include_bytes!("fixtures/silence.opus");
/// Of `PLAIN`.
const SECOND: i64 = 1071;

/// A server with one library, whose only folder is empty at first.
struct Home {
    server: Server,
    root: PathBuf,
    library: i64,
    dir: TempDir,
}

impl Home {
    async fn new() -> Self {
        let (server, dir) = (Server::start().await, TempDir::new().unwrap());
        let root = dir.path().join("books");
        fs::create_dir(&root).unwrap();
        let mut home = Self { server, root, library: 0, dir };
        let (status, library) = home
            .admin(Method::POST, "/libraries", json!({ "name": "Livres", "folders": [home.root] }))
            .await;
        assert_eq!(status, StatusCode::CREATED, "{library}");
        home.library = library["id"].as_i64().unwrap();
        home
    }

    async fn admin(&self, method: Method, uri: &str, body: Value) -> (StatusCode, Value) {
        let body = Some(body).filter(|body| !body.is_null());
        self.server.call(&self.server.admin, method, &format!("/api/v1{uri}"), body).await
    }

    fn add(&self, path: &str, content: impl AsRef<[u8]>) {
        let path = self.root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    fn rename(&self, from: &str, to: &str) {
        let to = self.root.join(to);
        fs::create_dir_all(to.parent().unwrap()).unwrap();
        fs::rename(self.root.join(from), to).unwrap();
    }

    /// Scans when nothing has changed for a while.
    async fn scan(&self) -> Value {
        settle(&self.root);
        self.scan_now().await
    }

    async fn scan_now(&self) -> Value {
        job(&self.server, &scan::LIBRARY, self.library, &Stop::default()).await.unwrap();
        let (status, outcome) = self
            .admin(Method::GET, &format!("/libraries/{}/scan", self.library), Value::Null)
            .await;
        assert_eq!(status, StatusCode::OK);
        outcome
    }

    /// Sends a picture as the administrator.
    async fn send_cover(&self, item: i64, picture: impl Into<Bytes>) -> (StatusCode, Value) {
        let request = Request::put(format!("/api/v1/items/{item}/cover"))
            .header("host", "127.0.0.1:7733")
            .header("authorization", format!("Bearer {}", self.server.admin))
            .body(Body::from(picture.into()));
        let router = http::router(self.server.app.clone(), Vec::new());
        let answer = router.oneshot(request.unwrap()).await.unwrap();
        let (status, body) = (answer.status(), answer.into_body().collect().await.unwrap());
        (status, serde_json::from_slice(&body.to_bytes()).unwrap_or(Value::Null))
    }

    async fn book(&self, id: i64) -> Value {
        self.admin(Method::GET, &format!("/items/{id}"), Value::Null).await.1
    }

    /// Path and number of each book that is there, in the order of the paths.
    async fn books(&self) -> Vec<(String, i64)> {
        self.rows("select path, id from item where missing_at is null order by path").await
    }

    async fn id(&self, path: &str) -> i64 {
        let books = self.books().await;
        let found = books.iter().find(|(known, _)| known == path);
        found.unwrap_or_else(|| panic!("{path} is not in {books:?}")).1
    }

    async fn rows(&self, sql: &'static str) -> Vec<(String, i64)> {
        let read = self.server.app.db.read(move |c| {
            let mut statement = c.prepare(sql)?;
            let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        });
        read.await.unwrap()
    }

    /// The listener stops there.
    async fn listen(&self, item: i64, position: i64) {
        let write = self.server.app.db.write(move |t| {
            t.execute(
                "insert into progress (user_id, item_id, position_ms, listened_at, started_at)
                 values (?1, ?2, ?3, 1, 1)",
                params![LISTENER, item, position],
            )?;
            Ok(())
        });
        write.await.unwrap();
    }

    async fn positions(&self) -> Vec<(String, i64)> {
        self.rows(
            "select item.path, position_ms from progress join item on id = item_id order by path",
        )
        .await
    }

    /// In how many minutes the next scan is.
    async fn next_scan(&self) -> i64 {
        let sql = "select key, run_at from job where kind = 'scan' and state = 'queued'";
        let jobs = self.rows(sql).await;
        let [(key, at)] = &jobs[..] else { panic!("{jobs:?}") };
        assert_eq!(*key, self.library.to_string());
        (at - chapiton::app::now_ms() + 30_000) / 60_000
    }
}

/// What the runner does with a job, without waiting for it.
async fn job(server: &Server, kind: &Kind, key: i64, stop: &Stop) -> chapiton::Result<()> {
    let (name, key) = (kind.name, key.to_string());
    let task = Task { id: 0, key: key.clone(), payload: Value::Null, stop: stop.clone() };
    let taken = server.app.db.write(move |t| {
        t.execute("delete from job where kind = ?1 and key = ?2", [name, &*key])?;
        jobs::plan(t)
    });
    taken.await.unwrap();
    (kind.run)(server.app.clone(), task).await
}

/// Waits for what the runner does by itself.
async fn until(app: &App, sql: &'static str) {
    let is_true = async || {
        let read = app.db.read(move |c| Ok(c.query_row(sql, [], |row| row.get(0))?));
        read.await.unwrap()
    };
    let wait = async {
        while !is_true().await {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), wait).await.expect(sql);
}

/// As if everything written a moment ago was written yesterday, each file at
/// its own time.
fn settle(folder: &Path) {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    for entry in fs::read_dir(folder).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_dir() {
            settle(&entry.path());
        } else if entry.file_type().unwrap().is_file() {
            let age = 90_000 + NEXT.fetch_add(1, Ordering::Relaxed);
            make_older(&entry.path(), age);
        }
    }
    make_older(folder, 80_000);
}

fn make_older(path: &Path, seconds: u64) {
    let is_new = date(path).elapsed().is_ok_and(|age| age < Duration::from_secs(3600));
    if is_new {
        set_date(path, SystemTime::now() - Duration::from_secs(seconds));
    }
}

fn date(path: &Path) -> SystemTime {
    fs::metadata(path).unwrap().modified().unwrap()
}

fn set_date(path: &Path, date: SystemTime) {
    File::open(path).unwrap().set_modified(date).unwrap();
}

/// Nobody can read it any more, and nothing tells from outside. A scan that
/// opens it finds it broken.
fn poison(path: &Path) {
    let (before, size) = (date(path), fs::metadata(path).unwrap().len());
    fs::write(path, vec![b'?'; size as usize]).unwrap();
    set_date(path, before);
}

/// The system does not let it be read any more, as a share that answers half of
/// the time. `false` for the root user, whom nothing stops.
fn refuse(path: &Path) -> bool {
    fs::set_permissions(path, fs::Permissions::from_mode(0o000)).unwrap();
    File::open(path).is_err()
}

fn allow(path: &Path) {
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn poison_all(folder: &Path) {
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() { poison_all(&path) } else { poison(&path) }
    }
}

/// One second of silence with an ID3 tag.
fn mp3(tags: &[(&str, &str)]) -> Vec<u8> {
    let text = |(name, value): &(&str, &str)| frame(name, &[b"\x03", value.as_bytes()].concat());
    with_tag(&tags.iter().flat_map(text).collect::<Vec<_>>())
}

fn with_tag(frames: &[u8]) -> Vec<u8> {
    [b"ID3\x04\0\0", &synchsafe(frames.len())[..], frames, PLAIN].concat()
}

fn frame(name: &str, content: &[u8]) -> Vec<u8> {
    [name.as_bytes(), &synchsafe(content.len()), &[0, 0], content].concat()
}

fn synchsafe(size: usize) -> [u8; 4] {
    [21, 14, 7, 0].map(|shift| (size >> shift & 127) as u8)
}

fn picture(width: u16, height: u16) -> Vec<u8> {
    let mut jpeg = Vec::new();
    let pixels = [200, 40, 30].repeat(usize::from(width) * usize::from(height));
    jpeg_encoder::Encoder::new(&mut jpeg, 80)
        .encode(&pixels, width, height, jpeg_encoder::ColorType::Rgb)
        .unwrap();
    jpeg
}

/// Hours of silence in a few kB: one byte lasts a second.
fn wav(seconds: usize, tags: &[(&str, &str)]) -> Vec<u8> {
    let chunk = |name: &[u8], content: &[u8]| {
        let end = vec![0; content.len() % 2];
        [name, &(content.len() as u32).to_le_bytes(), content, &end].concat()
    };
    let tags = mp3(tags);
    let content = [
        b"WAVE",
        &chunk(b"fmt ", b"\x01\0\x01\0\x01\0\0\0\x01\0\0\0\x01\0\x08\0")[..],
        &chunk(b"data", &vec![0x80; seconds]),
        &chunk(b"id3 ", &tags[..tags.len() - PLAIN.len()]),
    ];
    chunk(b"RIFF", &content.concat())
}

fn names(list: &Value, name: &str) -> Vec<String> {
    let names = list.as_array().unwrap().iter();
    names.map(|one| one[name].as_str().unwrap().to_owned()).collect()
}

/// Paths below the library folder, with the reason of each.
fn problems(home: &Home, outcome: &Value) -> Vec<(String, String)> {
    let root = home.root.to_str().unwrap();
    let problems = outcome["problems"].as_array().unwrap().iter();
    let mut problems: Vec<_> = problems
        .map(|problem| {
            let path = problem["path"].as_str().unwrap().strip_prefix(root).unwrap();
            let path = path.trim_start_matches('/').to_owned();
            (path, problem["reason"].as_str().unwrap().to_owned())
        })
        .collect();
    problems.sort();
    problems
}

fn pairs(expected: &[(&str, &str)]) -> Vec<(String, String)> {
    expected.iter().map(|(a, b)| ((*a).to_owned(), (*b).to_owned())).collect()
}

fn counts(outcome: &Value) -> [i64; 5] {
    ["books", "added", "changed", "missing", "waiting"].map(|name| outcome[name].as_i64().unwrap())
}

#[tokio::test]
async fn a_second_scan_opens_no_file() {
    let home = Home::new().await;
    for number in 1..=3 {
        home.add(&format!("Anne Durand/Le Phare/{number}.mp3"), mp3(&[("TIT2", "Un")]));
    }
    home.add("Anne Durand/Le Phare/cover.jpg", picture(20, 20));
    home.add("Le Vent/Le Vent.m4b", M4B);
    home.add("Le Vent/metadata.json", "{ not json");
    home.add("Contes/a.mp3", mp3(&[("TALB", "La Clef")]));
    home.add("Contes/b.mp3", mp3(&[("TALB", "Le Puits")]));
    home.add("Contes/c.mp3", "this is not a sound");
    home.add("Seul.flac", FLAC);
    home.add("Rien/bruit.mp3", "neither is this");

    let first = home.scan().await;
    assert_eq!(counts(&first), [5, 5, 0, 0, 0], "{first}");
    let broken = [
        ("Contes/c.mp3", "file_broken"),
        ("Le Vent/metadata.json", "json_broken"),
        ("Rien/bruit.mp3", "file_broken"),
    ];
    assert_eq!(problems(&home, &first), pairs(&broken));
    let books = home.books().await;
    let mut before = Vec::new();
    for (_, id) in &books {
        before.push(home.book(*id).await);
    }

    poison_all(&home.root);
    for _ in 0..2 {
        let next = home.scan().await;
        assert_eq!(counts(&next), [5, 0, 0, 0, 0], "{next}");
        // What was wrong is still said.
        assert_eq!(problems(&home, &next), pairs(&broken));
        assert_eq!(home.books().await, books);
        for ((_, id), before) in books.iter().zip(&before) {
            assert_eq!(home.book(*id).await, *before);
        }
    }

    // The proof that opening one would have been noticed.
    let touched = home.root.join("Seul.flac");
    set_date(&touched, date(&touched) + Duration::from_secs(1));
    let last = home.scan().await;
    assert!(problems(&home, &last).contains(&("Seul.flac".into(), "file_broken".into())));
}

#[tokio::test]
async fn only_the_file_that_changed_is_opened() {
    let home = Home::new().await;
    let file = |number: usize| {
        let title = format!("{number}{}", "e partie".repeat(number));
        mp3(&[("TALB", "Le Phare"), ("TIT2", &title), ("TRCK", &number.to_string())])
    };
    for number in 1..=3 {
        home.add(&format!("Le Phare/{number}.mp3"), file(number));
    }
    home.scan().await;
    let id = home.id("Le Phare").await;
    let numbers = "select path, id from file order by position";
    let before = home.rows(numbers).await;

    // The first one says what the book is, and is the only one read again.
    poison(&home.root.join("Le Phare/2.mp3"));
    poison(&home.root.join("Le Phare/3.mp3"));
    home.add("Le Phare/0.mp3", mp3(&[("TALB", "Le Phare"), ("TRCK", "4"), ("TIT2", "Fin")]));
    let outcome = home.scan().await;
    assert_eq!((counts(&outcome), problems(&home, &outcome)), ([1, 0, 1, 0, 0], vec![]));
    let book = home.book(id).await;
    assert_eq!((&book["title"], &book["files"]), (&json!("Le Phare"), &json!(4)));
    assert_eq!(book["duration_ms"], json!(4 * SECOND));
    // Its track number puts it last, although the numbers of the others were
    // not read this time.
    let after = home.rows(numbers).await;
    assert_eq!(after[..3], before[..]);
    assert_eq!(after[3].0, "Le Phare/0.mp3");
}

/// Programs that cut a book in equal parts give one date to all of them.
#[tokio::test]
async fn equal_files_are_not_taken_for_each_other() {
    let home = Home::new().await;
    let day = SystemTime::now() - Duration::from_secs(500_000);
    let add = |name: &str| {
        home.add(&format!("x/{name}.mp3"), mp3(&[("TALB", "Le Phare"), ("TIT2", name)]));
        set_date(&home.root.join(format!("x/{name}.mp3")), day);
    };
    for name in ["B", "C", "D"] {
        add(name);
    }
    home.scan().await;
    let titles = "select path || title, id from file order by position";
    let before = home.rows(titles).await;
    add("A");
    home.scan().await;
    let after = home.rows(titles).await;
    assert_eq!((after[0].0.as_str(), &after[1..]), ("x/A.mp3A", &before[..]));
}

/// Neither their sizes nor their dates tell which one is which.
#[tokio::test]
async fn equal_files_that_change_places_are_read_again() {
    let home = Home::new().await;
    let day = SystemTime::now() - Duration::from_secs(500_000);
    for name in ["1", "2", "3"] {
        home.add(&format!("x/{name}.mp3"), mp3(&[("TALB", "Le Phare"), ("TIT2", name)]));
        set_date(&home.root.join(format!("x/{name}.mp3")), day);
    }
    home.scan().await;
    home.rename("x/2.mp3", "x/1.mp3");
    home.rename("x/3.mp3", "x/2.mp3");
    home.scan().await;
    let titles = home.rows("select title, start_ms from file order by position").await;
    assert_eq!(titles, [("2".to_owned(), 0), ("3".to_owned(), SECOND)]);
}

#[tokio::test]
async fn files_that_are_numbered_again_keep_their_own_numbers() {
    let home = Home::new().await;
    let part = |title: &str| mp3(&[("TALB", "Le Phare"), ("TIT2", title)]);
    home.add("x/1.mp3", part("La lampe"));
    home.add("x/2.mp3", part("La tempête"));
    home.scan().await;
    let files = "select title, id from file order by position";
    let before = home.rows(files).await;
    home.rename("x/2.mp3", "x/3.mp3");
    home.rename("x/1.mp3", "x/2.mp3");
    home.add("x/1.mp3", part("Avant"));
    // The last one is not opened: nothing in it is new.
    settle(&home.root);
    poison(&home.root.join("x/3.mp3"));
    let outcome = home.scan().await;
    assert_eq!(problems(&home, &outcome), vec![]);
    let after = home.rows(files).await;
    assert_eq!((after[0].0.as_str(), &after[1..]), ("Avant", &before[..]));
}

#[tokio::test]
async fn another_file_says_what_the_book_is() {
    let home = Home::new().await;
    for name in ["1", "2", "3"] {
        home.add(&format!("x/{name}.mp3"), mp3(&[("TALB", "Le Phare"), ("TIT2", name)]));
    }
    home.scan().await;
    fs::remove_file(home.root.join("x/1.mp3")).unwrap();
    poison(&home.root.join("x/3.mp3"));
    // Only one more file is opened.
    assert_eq!(problems(&home, &home.scan().await), vec![]);
    home.add("x/metadata.json", json!({ "title": "Le Grand Phare" }).to_string());
    assert_eq!(problems(&home, &home.scan().await), vec![]);
    assert_eq!(home.book(home.id("x").await).await["title"], "Le Grand Phare");

    // The first file names nobody, and the one that did is gone.
    home.add("y/1.mp3", mp3(&[("TPE1", "Anne Durand")]));
    for name in ["2", "3"] {
        home.add(&format!("y/{name}.mp3"), mp3(&[("TALB", "La Mer"), ("TIT2", name)]));
    }
    home.scan().await;
    let id = home.id("y").await;
    assert_eq!(home.book(id).await["title"], "La Mer");
    fs::remove_file(home.root.join("y/2.mp3")).unwrap();
    home.scan().await;
    assert_eq!(home.book(id).await["title"], "La Mer");
}

#[tokio::test]
async fn a_book_that_moves_keeps_its_positions() {
    let home = Home::new().await;
    for (path, title) in
        [("A/Le Phare", "Le Phare"), ("A/La Mer", "La Mer du Nord"), ("Seul", "Seul")]
    {
        home.add(&format!("{path}/1.mp3"), mp3(&[("TALB", title)]));
        home.add(&format!("{path}/2.mp3"), mp3(&[("TALB", title), ("TIT2", "La suite")]));
    }
    home.scan().await;
    let (phare, mer, seul) =
        (home.id("A/Le Phare").await, home.id("A/La Mer").await, home.id("Seul").await);
    for (item, position) in [(phare, 111), (mer, 222), (seul, 333)] {
        home.listen(item, position).await;
    }

    // Renamed, moved with its files renamed, and left where it was.
    home.rename("A/Le Phare", "Anne Durand/Le Phare (2015)");
    home.rename("Seul", "Anne Durand/Tout seul");
    home.rename("Anne Durand/Tout seul/1.mp3", "Anne Durand/Tout seul/01 - Début.mp3");
    let outcome = home.scan().await;
    assert_eq!(counts(&outcome), [3, 0, 2, 0, 0], "{outcome}");
    let places = [
        ("A/La Mer".to_owned(), 222),
        ("Anne Durand/Le Phare (2015)".to_owned(), 111),
        ("Anne Durand/Tout seul".to_owned(), 333),
    ];
    assert_eq!(home.positions().await, places);
    assert_eq!(home.id("Anne Durand/Le Phare (2015)").await, phare);

    // Two books exchange their folders: the files say which one is which.
    home.rename("A/La Mer", "ailleurs");
    home.rename("Anne Durand/Le Phare (2015)", "A/La Mer");
    home.rename("ailleurs", "Anne Durand/Le Phare (2015)");
    home.scan().await;
    assert_eq!(home.id("A/La Mer").await, phare);
    assert_eq!(home.id("Anne Durand/Le Phare (2015)").await, mer);
    assert_eq!(home.book(mer).await["title"], "La Mer du Nord");
    assert_eq!(home.positions().await.len(), 3);

    // To another library.
    let other = home.dir.path().join("other");
    fs::create_dir(&other).unwrap();
    let new = json!({ "name": "Autres", "folders": [other] });
    let library = home.admin(Method::POST, "/libraries", new).await.1["id"].as_i64().unwrap();
    fs::rename(home.root.join("A/La Mer"), other.join("Le Phare")).unwrap();
    settle(&other);
    // Whichever is scanned first.
    job(&home.server, &scan::LIBRARY, library, &Stop::default()).await.unwrap();
    let book = home.book(phare).await;
    let place = json!(other.join("Le Phare"));
    assert_eq!((&book["library_id"], &book["path"]), (&json!(library), &place));
    assert_eq!(counts(&home.scan().await), [2, 0, 0, 0, 0]);
    assert_eq!(home.positions().await.len(), 3);
}

/// A volume comes before the others, so each folder takes the next number.
#[tokio::test]
async fn a_series_that_is_numbered_again_moves_nobody() {
    let home = Home::new().await;
    let titles = [("1", "Le Phare"), ("2", "La Mer du Nord"), ("3", "Le Puits")];
    // Folders, files side by side, and files whose tags say nothing.
    let places = |number: &str| {
        [("Saga/Tome {}/1.mp3", 1), ("Cycle/Tome {}.mp3", 1), ("Suite/Tome {}/1.mp3", 0)]
            .map(|(place, tagged)| (place.replace("{}", number), tagged == 1))
    };
    let sound = |title: &str, tagged: bool| match tagged {
        true => mp3(&[("TALB", title)]),
        false => mp3(&[("TXXX", title)]),
    };
    for (number, title) in titles {
        for (path, tagged) in places(number) {
            home.add(&path, sound(title, tagged));
        }
    }
    home.scan().await;
    let mut expected = Vec::new();
    for (path, id) in home.books().await {
        home.listen(id, id).await;
        let next = [("e 3", "e 4"), ("e 2", "e 3"), ("e 1", "e 2")];
        let next = next.iter().fold(path, |path, (from, to)| path.replace(from, to));
        expected.push((next, id));
    }
    for number in (1..=3).rev() {
        home.rename(&format!("Saga/Tome {number}"), &format!("Saga/Tome {}", number + 1));
        home.rename(&format!("Suite/Tome {number}"), &format!("Suite/Tome {}", number + 1));
        home.rename(&format!("Cycle/Tome {number}.mp3"), &format!("Cycle/Tome {}.mp3", number + 1));
    }
    for (path, tagged) in places("1") {
        home.add(&path, sound("Le Tout Premier Livre", tagged));
    }
    let outcome = home.scan().await;
    assert_eq!(counts(&outcome), [12, 3, 9, 0, 0], "{outcome}");
    assert_eq!(home.positions().await, expected);
    assert_eq!(home.book(home.id("Saga/Tome 1").await).await["title"], "Le Tout Premier Livre");
    assert_eq!(counts(&home.scan().await), [12, 0, 0, 0, 0]);
}

/// Files beside each other are looked at again for the one that was replaced.
#[tokio::test]
async fn nothing_is_counted_twice() {
    let home = Home::new().await;
    for name in ["a", "b", "c"] {
        home.add(&format!("{name}.mp3"), mp3(&[("TALB", name)]));
    }
    home.scan().await;
    home.add("a.mp3", mp3(&[("TALB", "a"), ("TIT2", "Un")]));
    home.add("c.mp3", mp3(&[("TALB", "c"), ("TIT2", "Un")]));
    settle(&home.root);
    home.add("d.mp3", mp3(&[("TALB", "d")]));
    assert_eq!(counts(&home.scan_now().await), [3, 0, 2, 0, 1]);
}

/// A folder named "Lecture", where one book replaces the other.
#[tokio::test]
async fn another_book_in_the_same_folder_is_a_new_one() {
    const HOUR: usize = 3600;
    let home = Home::new().await;
    let (phare, mer) = (("TALB", "Le Phare"), ("TALB", "La Mer"));
    let asin = |code| ("TXXX", code);
    let (first, second) = (asin("ASIN\0B000000001"), asin("ASIN\0B000000002"));
    let isbn = [asin("ISBN\x002-07-036822-X"), asin("ISBN\x00978-2-07-036822-8")];
    // What was there, what is there now, and whether it is another book.
    let cases = [
        (wav(9 * HOUR, &[phare]), wav(7 * HOUR, &[mer]), true),
        (wav(9 * HOUR, &[phare, first]), wav(7 * HOUR, &[phare, second]), true),
        (wav(9 * HOUR, &[phare, first]), wav(9 * HOUR, &[mer, second]), true),
        // Another recording, other tags, or both but the same number.
        (wav(9 * HOUR, &[phare]), wav(7 * HOUR, &[("TALB", "« LEPHÂRE ! »")]), false),
        (wav(9 * HOUR, &[phare]), wav(9 * HOUR + 60, &[mer]), false),
        (wav(9 * HOUR, &[phare, isbn[0]]), wav(7 * HOUR, &[mer, isbn[1]]), false),
        // Two shops sell it, each with its own number.
        (wav(9 * HOUR, &[phare, first]), wav(9 * HOUR, &[phare, second]), false),
        // Without tags, it had the name of its folder.
        (wav(9 * HOUR, &[]), wav(7 * HOUR, &[mer]), true),
    ];
    // Nobody can tell a note from what makes another book: with another length,
    // only the whole title counts.
    let titles = [
        ("Dune", "Le Messie de Dune"),
        ("Le Phare", "Le Phare (version longue)"),
        ("Les Misérables (Tome I)", "Les Misérables (Tome II)"),
        (
            "The Way of Kings (1 of 5) [Dramatized Adaptation]",
            "The Way of Kings (2 of 5) [Dramatized Adaptation]",
        ),
        ("Le Phare (Partie 1)", "Le Phare (Partie 2)"),
        ("Le Phare (1/2)", "Le Phare (2/2)"),
        ("Dune - Livre audio", "Hypérion - Livre audio"),
        ("Le Phare - Lu par Paul Petit", "La Mer - Lu par Paul Petit"),
    ];
    let other = |(before, after)| {
        (wav(9 * HOUR, &[("TALB", before)]), wav(7 * HOUR, &[("TALB", after)]), true)
    };
    let cases: Vec<_> = cases.into_iter().chain(titles.map(other)).collect();
    for (index, (before, ..)) in cases.iter().enumerate() {
        home.add(&format!("{index}/Lecture/a.wav"), before);
    }
    home.scan().await;
    let books = home.books().await;
    for (position, (_, id)) in books.iter().enumerate() {
        home.listen(*id, position as i64).await;
    }
    for (index, (_, after, _)) in cases.iter().enumerate() {
        let place = home.root.join(format!("{index}/Lecture"));
        fs::rename(place.join("a.wav"), home.dir.path().join(format!("{index}.wav"))).unwrap();
        home.add(&format!("{index}/Lecture/b.wav"), after);
    }
    let outcome = home.scan().await;
    for (path, id) in &books {
        let is_another = cases[path.split('/').next().unwrap().parse::<usize>().unwrap()].2;
        assert_eq!(home.id(path).await != *id, is_another, "{path}");
        // Nobody loses a position, whichever book it is.
        assert_eq!(home.book(*id).await["missing_at"].is_i64(), is_another, "{path}");
    }
    assert_eq!(counts(&outcome), [16, 12, 4, 12, 0], "{outcome}");
    assert_eq!(home.positions().await.len(), 16);

    // It comes back somewhere else, and is the book that people know.
    fs::create_dir(home.root.join("Le Phare")).unwrap();
    fs::rename(home.dir.path().join("0.wav"), home.root.join("Le Phare/a.wav")).unwrap();
    home.scan().await;
    assert_eq!(home.id("Le Phare").await, books[0].1);
}

/// Until all of them can be read, nobody knows which book it is.
#[tokio::test]
async fn new_files_that_are_refused_replace_nothing() {
    let home = Home::new().await;
    home.add("Lecture/1.wav", wav(9000, &[("TALB", "Le Phare")]));
    home.scan().await;
    let id = home.id("Lecture").await;
    let before = home.book(id).await;
    fs::remove_file(home.root.join("Lecture/1.wav")).unwrap();
    for name in ["a", "b", "c"] {
        home.add(&format!("Lecture/{name}.wav"), wav(4000, &[("TALB", "La Mer")]));
    }
    settle(&home.root);
    let file = home.root.join("Lecture/b.wav");
    if !refuse(&file) {
        return;
    }
    let outcome = home.scan_now().await;
    assert_eq!(problems(&home, &outcome), pairs(&[("Lecture/b.wav", "file_unreadable")]));
    assert_eq!(home.book(id).await, before);
    allow(&file);
    assert_eq!(counts(&home.scan_now().await), [1, 1, 0, 1, 0]);
    assert_ne!(home.id("Lecture").await, id);
}

#[tokio::test]
async fn a_copy_never_takes_the_place_of_the_book() {
    let home = Home::new().await;
    home.add("Le Phare/1.mp3", mp3(&[("TALB", "Le Phare")]));
    home.scan().await;
    let id = home.id("Le Phare").await;
    home.listen(id, 500).await;

    // With the dates of the first one, as many programs do.
    home.add("Copie/1.mp3", mp3(&[("TALB", "Le Phare")]));
    set_date(&home.root.join("Copie/1.mp3"), date(&home.root.join("Le Phare/1.mp3")));
    let outcome = home.scan().await;
    assert_eq!(counts(&outcome), [2, 1, 0, 0, 0], "{outcome}");
    assert_eq!(home.id("Le Phare").await, id);

    // The first copy is removed after a scan saw both: the book is the same.
    fs::remove_dir_all(home.root.join("Le Phare")).unwrap();
    let outcome = home.scan().await;
    assert_eq!(outcome["missing"], 0);
    assert_eq!(home.books().await, [("Copie".to_owned(), id)]);
    assert_eq!(home.positions().await, [("Copie".to_owned(), 500)]);

    // Other dates, other tags and another folder, all at once.
    fs::remove_dir_all(home.root.join("Copie")).unwrap();
    home.add("Anne Durand/Le Phare/01.mp3", mp3(&[("TALB", "Le Phare"), ("TPE1", "Anne Durand")]));
    home.scan().await;
    assert_eq!(home.books().await, [("Anne Durand/Le Phare".to_owned(), id)]);
    assert_eq!(home.book(id).await["authors"][0]["name"], "Anne Durand");
    assert_eq!(home.positions().await.len(), 1);
}

/// Nobody knows if a book left while its folder cannot be read.
#[tokio::test]
async fn a_copy_of_what_cannot_be_read_now_is_another_book() {
    let home = Home::new().await;
    home.add("A/Le Phare/1.mp3", PLAIN);
    home.scan().await;
    let before = home.books().await;
    home.add("B/Le Phare/1.mp3", PLAIN);
    let copied = date(&home.root.join("A/Le Phare/1.mp3"));
    set_date(&home.root.join("B/Le Phare/1.mp3"), copied);
    settle(&home.root);
    refuse(&home.root.join("A/Le Phare"));
    home.scan_now().await;
    allow(&home.root.join("A/Le Phare"));
    home.scan_now().await;
    assert_eq!(home.id("A/Le Phare").await, before[0].1);
}

#[tokio::test]
async fn a_copy_that_somebody_listens_to_stays_another_book() {
    let home = Home::new().await;
    home.add("A/1.mp3", mp3(&[("TALB", "Le Phare")]));
    home.add("B/1.mp3", mp3(&[("TALB", "Le Phare")]));
    home.scan().await;
    let (a, b) = (home.id("A").await, home.id("B").await);
    home.listen(a, 100).await;
    home.listen(b, 200).await;
    fs::remove_dir_all(home.root.join("A")).unwrap();
    assert_eq!(counts(&home.scan().await), [1, 0, 0, 1, 0]);
    assert_eq!(home.positions().await, [("A".to_owned(), 100), ("B".to_owned(), 200)]);
    // Also if they opened it after the scan looked.
    home.server.app.db.write(move |t| scan::store::reunite(t, a, b)).await.unwrap();
    assert_eq!(home.positions().await, [("A".to_owned(), 100), ("B".to_owned(), 200)]);
}

/// As long and as heavy, but cut somewhere else.
#[tokio::test]
async fn books_are_only_copies_if_each_file_is_as_long() {
    let home = Home::new().await;
    for (name, seconds) in [("A/1", 1000), ("A/2", 2000), ("B/1", 1500), ("B/2", 1500)] {
        home.add(&format!("{name}.wav"), wav(seconds, &[("TALB", "Le Phare")]));
    }
    home.scan().await;
    let b = home.id("B").await;
    fs::remove_dir_all(home.root.join("A")).unwrap();
    assert_eq!(counts(&home.scan().await), [1, 0, 0, 1, 0]);
    assert_eq!(home.books().await, [("B".to_owned(), b)]);
}

#[tokio::test]
async fn a_disk_that_is_not_mounted_changes_nothing() {
    let home = Home::new().await;
    home.add("Le Phare/1.mp3", PLAIN);
    home.add("La Mer/1.mp3", VBR);
    home.scan().await;
    let books = home.books().await;
    let away = home.dir.path().join("away");
    fs::rename(&home.root, &away).unwrap();
    assert_eq!(problems(&home, &home.scan_now().await), pairs(&[("", "folder_unreadable")]));
    assert_eq!(home.books().await, books);

    // An empty folder is what is left where a disk was.
    fs::create_dir(&home.root).unwrap();
    fs::write(home.root.join(".hidden"), "").unwrap();
    assert_eq!(problems(&home, &home.scan().await), pairs(&[("", "folder_empty")]));
    assert_eq!(home.books().await, books);
    // The same for one book that is asked for.
    job(&home.server, &scan::BOOK, books[0].1, &Stop::default()).await.unwrap();
    assert_eq!(home.books().await, books);

    fs::remove_dir_all(&home.root).unwrap();
    fs::rename(&away, &home.root).unwrap();
    let outcome = home.scan().await;
    assert_eq!((counts(&outcome), problems(&home, &outcome)), ([2, 0, 0, 0, 0], vec![]));
}

#[tokio::test]
async fn a_disk_that_leaves_does_not_make_its_books_move() {
    let home = Home::new().await;
    let other = home.dir.path().join("other");
    fs::create_dir(&other).unwrap();
    let folders = json!({ "folders": [home.root, other] });
    let uri = format!("/libraries/{}", home.library);
    assert_eq!(home.admin(Method::PATCH, &uri, folders).await.0, StatusCode::OK);
    fs::create_dir(other.join("Le Phare")).unwrap();
    fs::write(other.join("Le Phare/1.mp3"), PLAIN).unwrap();
    settle(&other);
    home.add("La Mer/1.mp3", VBR);
    home.scan().await;
    let id = home.id("Le Phare").await;

    // The disk is away, and a copy of its book appears.
    home.add("Copie/1.mp3", PLAIN);
    set_date(&home.root.join("Copie/1.mp3"), date(&other.join("Le Phare/1.mp3")));
    let away = home.dir.path().join("away");
    fs::rename(&other, &away).unwrap();
    let outcome = home.scan().await;
    assert_eq!(outcome["added"], 1, "{outcome}");
    assert_eq!(home.id("Le Phare").await, id);

    // The same with another disk in its place, once the folder has a number.
    fs::rename(&away, &other).unwrap();
    fs::write(other.join(".chapiton-library"), "7\n").unwrap();
    home.scan().await;
    fs::rename(&other, &away).unwrap();
    fs::create_dir_all(other.join("Le Vent")).unwrap();
    home.add("Autre copie/1.mp3", PLAIN);
    set_date(&home.root.join("Autre copie/1.mp3"), date(&away.join("Le Phare/1.mp3")));
    let outcome = home.scan().await;
    assert_eq!(outcome["added"], 1, "{outcome}");
    assert_eq!(home.id("Le Phare").await, id);
}

#[tokio::test]
async fn files_that_come_back_are_the_same_book() {
    let home = Home::new().await;
    home.add("Le Phare/1.mp3", PLAIN);
    home.add("La Mer/1.mp3", VBR);
    home.scan().await;
    let id = home.id("Le Phare").await;
    home.listen(id, 700).await;

    let away = home.dir.path().join("away");
    fs::rename(home.root.join("Le Phare"), &away).unwrap();
    assert_eq!(counts(&home.scan().await), [1, 0, 0, 1, 0]);
    assert!(home.book(id).await["missing_at"].is_number());
    fs::rename(&away, home.root.join("Le Phare")).unwrap();
    assert_eq!(counts(&home.scan().await), [2, 0, 1, 0, 0]);
    assert!(home.book(id).await["missing_at"].is_null());

    // Back somewhere else, after a scan without it.
    fs::rename(home.root.join("Le Phare"), &away).unwrap();
    home.scan().await;
    fs::rename(&away, home.root.join("Retour")).unwrap();
    assert_eq!(home.scan().await["added"], 0);
    assert_eq!(home.positions().await, [("Retour".to_owned(), 700)]);
}

#[tokio::test]
async fn a_book_that_is_being_copied_waits() {
    let home = Home::new().await;
    home.add("Le Phare/1.mp3", mp3(&[("TIT2", "Un")]));
    home.scan().await;
    assert_eq!(home.next_scan().await, 6 * 60);
    let before = home.books().await;

    home.add("La Mer/1.mp3", PLAIN);
    home.add("Le Phare/2.mp3", PLAIN);
    // Many programs give a copy the date of the first file.
    let folder = home.root.join("La Mer");
    set_date(&folder.join("1.mp3"), SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000));
    let outcome = home.scan_now().await;
    assert_eq!(counts(&outcome), [1, 0, 0, 0, 2], "{outcome}");
    assert_eq!(home.books().await, before);
    assert_eq!(home.book(before[0].1).await["files"], 1);
    assert_eq!(home.next_scan().await, 1);

    // One that is being replaced does not go missing.
    fs::remove_file(home.root.join("Le Phare/1.mp3")).unwrap();
    home.scan_now().await;
    assert_eq!(home.books().await, before);

    assert_eq!(counts(&home.scan().await), [2, 1, 1, 0, 0]);
    assert_eq!(home.next_scan().await, 6 * 60);
}

#[tokio::test]
async fn a_scan_that_stops_in_the_middle_loses_nothing() {
    let home = Home::new().await;
    for number in 0..12 {
        let tags = [("TALB", &*format!("Livre {number}")), ("TPE1", "Anne Durand")];
        home.add(&format!("A/{number}/1.mp3"), mp3(&tags));
        home.add(&format!("A/{number}/2.mp3"), PLAIN);
    }
    home.scan().await;
    let books = home.books().await;
    for (_, id) in &books {
        home.listen(*id, 5).await;
    }

    home.rename("A", "Anne Durand");
    settle(&home.root);
    let stop = Stop::default();
    stop.now();
    let stopped = job(&home.server, &scan::LIBRARY, home.library, &stop).await;
    assert!(matches!(stopped, Err(Error::Interrupted)));
    assert_eq!(home.books().await, books);

    // The files of one book may take minutes.
    let mut walk = Walk::new(&home.root, "Anne Durand/3", home.server.dir.path()).unwrap();
    let book = walk.next(&Stop::default()).unwrap().unwrap();
    let read = scan::book::read(&home.root, &book, Vec::new(), false, &stop);
    assert!(matches!(read, Err(Error::Interrupted)));
    let separate = scan::book::are_separate(&home.root, &book.sounds, |_| true, &stop);
    assert!(matches!(separate, Err(Error::Interrupted)));
    // So may the names of one folder.
    let mut walk = Walk::new(&home.root, "", home.server.dir.path()).unwrap();
    assert!(matches!(walk.next(&stop), Err(Error::Interrupted)));
    assert!(walk.remaining() == 0 && walk.unreadable.is_empty() && walk.problems.is_empty());

    // As when the server stops: the work is dropped wherever it was.
    for millis in 1..=15 {
        let scan = home.server.app.clone();
        let task = Task {
            id: 0,
            key: home.library.to_string(),
            payload: Value::Null,
            stop: Stop::default(),
        };
        let work = (scan::LIBRARY.run)(scan, task);
        let _ = tokio::time::timeout(Duration::from_millis(millis), work).await;
    }
    home.scan().await;
    let after: Vec<_> =
        books.iter().map(|(path, id)| (path.replacen('A', "Anne Durand", 1), *id)).collect();
    assert_eq!(home.books().await, after);
    assert_eq!(home.positions().await.len(), 12);
}

#[tokio::test]
async fn the_search_for_missing_books_uses_an_index() {
    let server = Server::start().await;
    let read = server.app.db.read(|c| {
        let sql = format!("explain query plan {}", scan::store::PRESENT);
        let mut statement = c.prepare(&sql)?;
        let (mut rows, mut plan) = (statement.raw_query(), Vec::new());
        while let Some(row) = rows.next()? {
            plan.push(row.get::<_, String>(3)?);
        }
        Ok(plan)
    });
    let plan = read.await.unwrap();
    assert_eq!(plan, ["SEARCH item USING INDEX item_by_path (folder_id=? AND path>?)"]);
}

#[tokio::test]
async fn every_format_has_its_duration() {
    let home = Home::new().await;
    // The first frame only says how many follow.
    let next = VBR[4..].windows(2).position(|bytes| bytes == [0xff, 0xf3]).unwrap() + 4;
    let mut wav =
        b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x40\x1f\0\0\x01\0\x08\0".to_vec();
    wav.extend([b"data", &12_000_u32.to_le_bytes()[..], &[0x80; 12_000]].concat());
    let size = (wav.len() as u32 - 8).to_le_bytes();
    wav[4..8].copy_from_slice(&size);
    let mut short = M4B.to_vec();
    let duration = short.windows(4).position(|bytes| bytes == b"mvhd").unwrap() + 20;
    short[duration..duration + 4].copy_from_slice(&200_u32.to_be_bytes());
    // The durations that ffprobe finds, or ffmpeg when it reads every sound.
    let expected = [
        ("cbr.mp3", PLAIN, 1071, "mp3"),
        ("vbr with a header.mp3", VBR, 3624, "mp3"),
        ("vbr without.mp3", &VBR[next..], 3657, "mp3"),
        ("chapters.m4b", M4B, 2000, "aac"),
        ("short header.m4b", &short, 2090, "aac"),
        ("silence.flac", FLAC, 1000, "flac"),
        ("silence.opus", OPUS, 1000, "opus"),
        ("silence.wav", &wav, 1500, "pcm"),
    ];
    for (name, content, ..) in &expected {
        home.add(name, content);
    }
    let outcome = home.scan().await;
    assert_eq!((counts(&outcome)[0], problems(&home, &outcome)), (8, vec![]));
    for (name, _, duration, codec) in expected {
        let book = home.book(home.id(name).await).await;
        let found = book["duration_ms"].as_i64().unwrap();
        assert!((found - duration).abs() <= 50, "{name}: {found} instead of {duration}");
        assert_eq!(book["format"]["codec"], codec, "{name}");
    }
}

#[tokio::test]
async fn discs_and_tracks_are_in_order() {
    let home = Home::new().await;
    // The names alone: 2 before 10, for the discs and for the files.
    for (disc, file) in [("CD10", "1"), ("CD 2", "10"), ("CD 2", "9"), ("cd1", "b")] {
        home.add(&format!("Anne Durand/Le Phare/{disc}/{file}.mp3"), mp3(&[("TIT2", file)]));
    }
    // A name comes before those that only add something to it.
    for name in ["Contes 2", "Contes (3)", "Contes"] {
        home.add(&format!("Contes/{name}.mp3"), mp3(&[("TIT2", name)]));
    }
    // The tags of a flat folder, whose names are in another order.
    for (name, disc, track) in
        [("a", "2/2", "1"), ("b", "1/2", "2"), ("c", "1/2", "1/9"), ("d", "2/2", "2")]
    {
        let tags = [("TALB", "La Mer"), ("TPOS", disc), ("TRCK", track)];
        home.add(&format!("La Mer/{name}.mp3"), mp3(&tags));
    }
    // Tags that contradict each other are not followed, nor those that some
    // files lack.
    let track = |number| ("TRCK", number);
    let disc = |number| ("TPOS", number);
    for (folder, tags) in [
        ("Le Puits", [&[track("3")][..], &[track("3")], &[track("1")]]),
        ("Le Vent", [&[track("2")], &[], &[track("1")]]),
        ("Le Port", [&[track("1"), disc("2")], &[track("1")], &[track("2")]]),
    ] {
        for (name, tags) in ["1", "2", "3"].iter().zip(tags) {
            home.add(&format!("{folder}/{name}.mp3"), mp3(&[tags, &[("TALB", folder)]].concat()));
        }
    }
    // Each disc has its own first track, and its folder says which disc it is.
    for (name, number) in [("CD1/a", "2"), ("CD1/b", "1"), ("CD2/a", "2"), ("CD2/b", "1")] {
        home.add(&format!("Les Dunes/{name}.mp3"), mp3(&[("TALB", "Dunes"), track(number)]));
    }
    home.scan().await;
    let files = home.rows("select path, start_ms from file order by item_id, position").await;
    let order: Vec<_> = files.iter().map(|(path, _)| path.as_str()).collect();
    let phare =
        ["cd1/b", "CD 2/9", "CD 2/10", "CD10/1"].map(|f| format!("Anne Durand/Le Phare/{f}.mp3"));
    let contes = ["Contes", "Contes (3)", "Contes 2"].map(|f| format!("Contes/{f}.mp3"));
    let mer = ["c", "b", "a", "d"].map(|f| format!("La Mer/{f}.mp3"));
    let dunes = ["CD1/b", "CD1/a", "CD2/b", "CD2/a"].map(|f| format!("Les Dunes/{f}.mp3"));
    let [puits, vent, port] = ["Le Puits", "Le Vent", "Le Port"]
        .map(|folder| ["1", "2", "3"].map(|f| format!("{folder}/{f}.mp3")));
    for expected in [&phare[..], &contes, &mer, &dunes, &puits, &vent, &port] {
        assert!(
            order.windows(expected.len()).any(|part| part == expected),
            "{expected:?}\n{order:?}"
        );
    }
    let starts: Vec<_> =
        files.iter().filter(|(path, _)| path.starts_with("La Mer")).map(|f| f.1).collect();
    assert_eq!(starts, [0, SECOND, 2 * SECOND, 3 * SECOND]);
}

#[tokio::test]
async fn what_a_book_is_comes_from_the_best_place() {
    let home = Home::new().await;
    let json = json!({
        "title": "Le Phare", "authors": ["Anne Durand"], "series": ["Les Étés #2"],
        "publishedYear": "1998", "chapters": [
            { "id": 0, "start": 0, "end": 0.5, "title": "Un" },
            { "id": 1, "start": 0.5, "end": 1, "title": "Deux" },
        ],
    });
    home.add("x/1.mp3", mp3(&[("TALB", "Faux titre"), ("TCOM", "Paul Petit")]));
    home.add("x/metadata.json", json.to_string());
    home.add("Anne Durand/les etes/3 - La Mer/a.mp3", PLAIN);
    home.add("Anne Durand/Les Étés/4 - Le Puits/a.mp3", VBR);
    home.add("Le Vent/a.m4b", M4B);
    home.scan().await;

    let book = home.book(home.id("x").await).await;
    assert_eq!(book["title"], "Le Phare");
    assert_eq!((&book["authors"][0]["name"], &book["year"]), (&json!("Anne Durand"), &json!(1998)));
    assert_eq!(book["narrators"][0]["name"], "Paul Petit");
    assert_eq!(
        book["chapters"],
        json!([{ "start_ms": 0, "title": "Un" }, { "start_ms": 500, "title": "Deux" }])
    );

    // One series, whoever wrote its name, and one author.
    let series = home.rows("select name, books from series").await;
    assert_eq!((series.len(), series[0].1), (1, 3), "{series:?}");
    assert_eq!(
        home.rows("select name, books from person where role = 'author' and name like 'Anne%'")
            .await,
        [("Anne Durand".to_owned(), 4)]
    );
    let mer = home.book(home.id("Anne Durand/les etes/3 - La Mer").await).await;
    assert_eq!((&mer["title"], &mer["series"][0]["number"]), (&json!("La Mer"), &json!("3")));
    assert_eq!(mer["series"][0]["after"]["title"], "Le Puits");

    let vent = home.book(home.id("Le Vent").await).await;
    assert_eq!((&vent["title"], &vent["year"]), (&json!("Le Vent du nord"), &json!(2015)));
    assert_eq!(
        vent["chapters"],
        json!([{ "start_ms": 0, "title": "Un départ" }, { "start_ms": 700, "title": "La mer" }])
    );
}

#[tokio::test]
async fn several_books_may_share_a_folder() {
    let home = Home::new().await;
    // Three books, then three parts of one.
    for title in ["La Clef", "Le Puits", "La Tour"] {
        home.add(&format!("Contes/{title}.mp3"), mp3(&[("TALB", title), ("TIT2", title)]));
    }
    for part in 1..=3 {
        let album = format!("Le Phare, partie {part}");
        home.add(&format!("Le Phare/{part}.mp3"), mp3(&[("TALB", &album)]));
    }
    home.scan().await;
    let paths = ["Contes/La Clef.mp3", "Contes/La Tour.mp3", "Contes/Le Puits.mp3", "Le Phare"];
    let books = home.books().await;
    assert_eq!(books.iter().map(|(path, _)| path.as_str()).collect::<Vec<_>>(), paths);
    assert_eq!(home.book(books[0].1).await["title"], "La Clef");

    // A book of one file is named after its folder, until another comes beside
    // it. It is the same book.
    home.add("Anne Durand/La Mer.mp3", mp3(&[("TALB", "La Mer")]));
    home.scan().await;
    let id = home.id("Anne Durand").await;
    home.listen(id, 9).await;
    home.add("Anne Durand/Le Vent.mp3", mp3(&[("TALB", "Le Vent")]));
    assert_eq!(home.scan().await["added"], 1);
    assert_eq!(home.id("Anne Durand/La Mer.mp3").await, id);
    fs::remove_file(home.root.join("Anne Durand/Le Vent.mp3")).unwrap();
    home.scan().await;
    assert_eq!(home.id("Anne Durand").await, id);
    assert_eq!(home.positions().await, [("Anne Durand".to_owned(), 9)]);
}

/// Two books in one folder. One of them could be the first part of the other, as
/// far as anybody knows now.
#[tokio::test]
async fn a_file_that_is_refused_does_not_put_two_books_together() {
    let home = Home::new().await;
    let add = |title: &str, author: &str| {
        let tags = [("TALB", title), ("TPE1", author)];
        home.add(&format!("Contes/{title}.mp3"), mp3(&tags));
    };
    add("La Clef", "Anne");
    add("Le Puits", "Anne");
    home.scan().await;
    let books = home.books().await;
    add("La Clef", "Anne Durand");
    add("Le Puits", "Anne Durand");
    settle(&home.root);
    let file = home.root.join("Contes/La Clef.mp3");
    if !refuse(&file) {
        return;
    }
    let outcome = home.scan_now().await;
    assert_eq!(home.books().await, books);
    assert_eq!(problems(&home, &outcome), pairs(&[("Contes/La Clef.mp3", "file_unreadable")]));
    allow(&file);
    assert_eq!(counts(&home.scan_now().await), [2, 0, 2, 0, 0]);
    assert_eq!(home.books().await, books);
    assert_eq!(home.rows("select path, id from item").await.len(), 2);
}

#[tokio::test]
async fn a_broken_file_stops_nothing() {
    let home = Home::new().await;
    home.add("Le Phare/1.mp3", mp3(&[("TALB", "Le Phare")]));
    home.add("Le Phare/2.mp3", [0; 3000]);
    home.add("Coupé/a.m4b", &M4B[..M4B.len() / 2]);
    // It says that it lasts a hundred years.
    let mut endless = M4B.to_vec();
    for name in [b"mvhd", b"mdhd"] {
        let duration = endless.windows(4).position(|bytes| bytes == name).unwrap() + 16;
        endless[duration..duration + 8].copy_from_slice(&[0, 0, 0, 1, 0xff, 0xff, 0xff, 0xff]);
    }
    home.add("Sans fin/a.m4b", endless);
    // One second has no parts: a reader divides by zero.
    let mut zero = M4B.to_vec();
    let scale = zero.windows(4).position(|bytes| bytes == b"mvhd").unwrap() + 16;
    zero[scale..scale + 4].fill(0);
    home.add("Zéro/a.m4b", zero);
    home.add("Vide/a.mp3", "");
    home.add("Vide/a.flac", "fLaC");
    home.add("Autre/a.wma", "a sound that no page plays");
    home.add("Autre/a.txt", "text");
    home.add("Bien/a.mp3", VBR);
    for ignored in [".trash/a.mp3", "@eaDir/a.mp3", "Bien/b.mp3.part", "Bien/._a.mp3"] {
        home.add(ignored, PLAIN);
    }
    let outcome = home.scan().await;
    assert_eq!(
        home.books().await.iter().map(|b| b.0.as_str()).collect::<Vec<_>>(),
        ["Bien", "Le Phare"]
    );
    let expected = [
        ("Autre/a.wma", "format_not_supported"),
        ("Coupé/a.m4b", "file_broken"),
        ("Le Phare/2.mp3", "file_broken"),
        ("Sans fin/a.m4b", "file_broken"),
        ("Vide/a.flac", "file_broken"),
        ("Zéro/a.m4b", "file_broken"),
    ];
    assert_eq!(problems(&home, &outcome), pairs(&expected));
    assert_eq!(home.book(home.id("Le Phare").await).await["files"], 1);

    // Repaired: the book appears, and nothing is wrong any more.
    home.add("Coupé/a.m4b", M4B);
    home.add("Le Phare/2.mp3", mp3(&[("TALB", "Le Phare"), ("TIT2", "2")]));
    let outcome = home.scan().await;
    assert_eq!((outcome["added"].clone(), problems(&home, &outcome).len()), (json!(1), 4));
    assert_eq!(home.book(home.id("Le Phare").await).await["files"], 2);
}

#[tokio::test]
async fn what_the_system_refuses_is_read_the_next_time() {
    let home = Home::new().await;
    let file = |name: &str| home.root.join("x").join(name);
    let part = |title| mp3(&[("TALB", "Faux titre"), ("TIT2", title)]);
    home.add("x/1.mp3", part("Un"));
    home.add("x/2.mp3", part("Deux"));
    home.add("x/3.mp3", part("Trois"));
    home.add("x/metadata.json", json!({ "title": "Le Phare" }).to_string());
    home.add("x/cover.jpg", picture(9, 9));
    settle(&home.root);
    if !refuse(&file("metadata.json")) || !refuse(&file("cover.jpg")) {
        return;
    }
    let outcome = home.scan_now().await;
    let refused = [("x/cover.jpg", "file_unreadable"), ("x/metadata.json", "file_unreadable")];
    assert_eq!(problems(&home, &outcome), pairs(&refused));
    allow(&file("metadata.json"));
    allow(&file("cover.jpg"));
    assert_eq!(problems(&home, &home.scan_now().await), vec![]);
    let id = home.id("x").await;
    let book = home.book(id).await;
    assert_eq!((&book["title"], book["cover"] == json!(0)), (&json!("Le Phare"), false));

    // A file that changed keeps its place and its number until it is read.
    let files = "select path || start_ms, id from file order by position";
    let before = home.rows(files).await;
    home.add("x/2.mp3", part("Encore"));
    settle(&home.root);
    refuse(&file("2.mp3"));
    home.scan_now().await;
    assert_eq!(home.rows(files).await, before);
    allow(&file("2.mp3"));
    home.scan_now().await;
    assert_eq!(home.rows(files).await, before);
    assert_eq!(home.book(id).await["chapters"][1]["title"], "Encore");
}

/// macOS refuses such a name.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_name_that_cannot_be_written_is_reported() {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
    let home = Home::new().await;
    home.add("Le Phare/1.mp3", PLAIN);
    let folder = home.root.join(OsStr::from_bytes(b"Caf\xe9"));
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("1.mp3"), PLAIN).unwrap();
    fs::write(home.root.join("Le Phare").join(OsStr::from_bytes(b"\xe9.mp3")), PLAIN).unwrap();
    let outcome = home.scan().await;
    assert_eq!(counts(&outcome), [1, 1, 0, 0, 0]);
    let problems = outcome["problems"].as_array().unwrap();
    assert_eq!(problems.len(), 2);
    assert!(problems.iter().all(|problem| problem["reason"] == "name_not_utf8"));
}

#[tokio::test]
async fn chapters_come_from_the_tags_or_from_the_files() {
    let home = Home::new().await;
    let chapter = |id: &str, start: u32, title: &str| {
        let times = [start, start + 1, u32::MAX, u32::MAX].map(u32::to_be_bytes).concat();
        let title = frame("TIT2", &[b"\x03", title.as_bytes()].concat());
        frame("CHAP", &[id.as_bytes(), b"\0", &times, &title].concat())
    };
    let tag = [chapter("a", 0, "Un départ"), chapter("b", 600, "La mer")].concat();
    home.add("Un/a.mp3", with_tag(&tag));
    for (name, title) in [("1", "Début"), ("2", "Track 02"), ("3", "Fin")] {
        home.add(&format!("Deux/{name}.mp3"), mp3(&[("TIT2", title)]));
    }
    home.add("Trois/a.mp3", with_tag(&tag));
    home.add("Trois/b.mp3", with_tag(&tag));
    home.scan().await;
    let chapters = |book: &Value| -> Vec<(i64, String)> {
        let chapters = book["chapters"].as_array().unwrap().iter();
        chapters
            .map(|c| (c["start_ms"].as_i64().unwrap(), c["title"].as_str().unwrap().to_owned()))
            .collect()
    };
    let one = home.book(home.id("Un").await).await;
    assert_eq!(chapters(&one), [(0, "Un départ".to_owned()), (600, "La mer".to_owned())]);
    let two = home.book(home.id("Deux").await).await;
    let expected =
        [(0, "Début"), (SECOND, ""), (2 * SECOND, "Fin")].map(|(at, t)| (at, t.to_owned()));
    assert_eq!(chapters(&two), expected);
    // Those of the second file start where it does, also when only the first
    // one is read again.
    let starts = [0, 600, SECOND, SECOND + 600];
    for _ in 0..2 {
        let three = chapters(&home.book(home.id("Trois").await).await);
        assert_eq!(three.iter().map(|chapter| chapter.0).collect::<Vec<_>>(), starts);
        home.add("Trois/a.mp3", with_tag(&tag));
        home.scan().await;
    }
}

#[tokio::test]
async fn the_names_of_the_files_are_those_of_the_chapters() {
    let home = Home::new().await;
    let whole = || mp3(&[("TALB", "Le Phare"), ("TIT2", "Le Phare"), ("TPE1", "Anne Durand")]);
    for name in ["01 - Le départ", "02 - Le Phare - Le port", "03 - Piste 3"] {
        home.add(&format!("Le Phare/{name}.mp3"), whole());
        home.add(&format!("La Mer/{name}.mp3"), whole());
    }
    home.add("Le Phare/04 - Le retour.mp3", mp3(&[("TALB", "Le Phare"), ("TIT2", "Fin")]));
    let chapters = json!([{ "start": 0, "title": "Un" }, { "start": 1, "title": "Deux" }]);
    home.add("La Mer/metadata.json", json!({ "chapters": chapters }).to_string());
    home.scan().await;
    let (phare, mer) = (home.id("Le Phare").await, home.id("La Mer").await);
    let chapters = async |id| names(&home.book(id).await["chapters"], "title");
    assert_eq!(chapters(phare).await, ["Le départ", "Le Phare - Le port", "", "Fin"]);
    assert_eq!(chapters(mer).await, ["Un", "Deux"]);

    // Another name is enough, and nothing is opened for it but the first file.
    for name in ["02 - Le Phare - Le port", "03 - Piste 3", "04 - Le retour"] {
        poison(&home.root.join(format!("Le Phare/{name}.mp3")));
    }
    home.rename("Le Phare/03 - Piste 3.mp3", "Le Phare/03 - La tempête.mp3");
    assert_eq!(problems(&home, &home.scan().await), vec![]);
    let expected = ["Le départ", "Le Phare - Le port", "La tempête", "Fin"];
    assert_eq!(chapters(phare).await, expected);
}

#[tokio::test]
async fn a_translator_is_not_an_author() {
    let home = Home::new().await;
    let by = |authors: &str| mp3(&[("TALB", "Le Phare"), ("TPE1", authors)]);
    home.add("a/1.mp3", by("Zoé Petit - traductrice, Anne Durand"));
    home.add("b/1.mp3", by("Zoé Petit - traductrice"));
    home.add("c/1.mp3", by("Le Phare"));
    let json = json!({ "authors": ["Jean-Marc Roy", "Léa Roy - illustrateur", "X - Y"] });
    home.add("c/metadata.json", json.to_string());
    home.scan().await;
    for (path, expected) in [
        ("a", vec!["Anne Durand"]),
        ("b", vec!["Zoé Petit"]),
        ("c", vec!["Jean-Marc Roy", "X - Y"]),
    ] {
        let book = home.book(home.id(path).await).await;
        assert_eq!(names(&book["authors"], "name"), expected, "{path}");
    }
}

/// The library was read by a version that knew nothing of the names of the files
/// and of the roles.
#[tokio::test]
async fn better_rules_reach_the_books_that_nobody_touched() {
    let home = Home::new().await;
    let tag = [("TALB", "Le Phare"), ("TIT2", "Le Phare")];
    let authors = ("TPE1", "Zoé Petit - traductrice; Anne Durand");
    for folder in ["a", "b"] {
        home.add(&format!("{folder}/01 - Le départ.mp3"), mp3(&[tag[0], tag[1], authors]));
        home.add(&format!("{folder}/02 - Le port.mp3"), mp3(&tag));
    }
    home.add("a/cover.jpg", picture(20, 20));
    home.add("a/bruit.mp3", "this is not a sound");
    let new = mp3(&[("TIT2", "Un format que ce serveur sait lire")]);
    home.add("b/03 - Fin.mp3", vec![b'?'; new.len()]);
    home.add("b/cover.jpg", "this is not a picture");
    let mut broken = vec![
        ("a/bruit.mp3", "file_broken"),
        ("b/03 - Fin.mp3", "file_broken"),
        ("b/cover.jpg", "cover_broken"),
    ];
    assert_eq!(problems(&home, &home.scan().await), pairs(&broken));
    let (a, b) = (home.id("a").await, home.id("b").await);
    let write = home.server.app.db.write(move |t| {
        for id in [a, b] {
            let authors = ["Zoé Petit - traductrice", "Anne Durand"].map(str::to_owned).into();
            let title = "Le Phare".to_owned();
            metadata::write(t, id, &Metadata { title, authors, ..Metadata::default() })?;
            t.execute("update chapter set title = '' where item_id = ?1", [id])?;
            let sql = "select fingerprint from item where id = ?1";
            let mut fingerprint: Vec<u8> = t.query_row(sql, [id], |row| row.get(0))?;
            fingerprint[32] &= 1;
            t.execute("update item set fingerprint = ?2 where id = ?1", params![id, fingerprint])?;
        }
        Ok(())
    });
    write.await.unwrap();
    // One of them was corrected.
    let change = json!({ "authors": ["Moi"] });
    assert_eq!(home.admin(Method::PATCH, &format!("/items/{b}"), change).await.0, StatusCode::OK);
    let chapters = json!([{ "start_ms": 0, "title": "À moi" }]);
    let uri = format!("/items/{b}/chapters");
    assert!(home.admin(Method::PUT, &uri, chapters).await.0.is_success());
    home.listen(a, 1500).await;
    let before = home.book(a).await;
    assert_eq!(names(&before["chapters"], "title"), ["", ""]);
    assert_eq!(names(&before["authors"], "name"), ["Zoé Petit - traductrice", "Anne Durand"]);

    let read = home.root.join("b/03 - Fin.mp3");
    let before_it = date(&read);
    fs::write(&read, new).unwrap();
    set_date(&read, before_it);
    broken.remove(1);
    let broken = pairs(&broken);

    // Of each book, only the file that says what it is, and those that no one could read.
    for path in ["a/02 - Le port.mp3", "a/cover.jpg", "b/02 - Le port.mp3"] {
        poison(&home.root.join(path));
    }
    let outcome = home.scan().await;
    assert_eq!(counts(&outcome), [2, 0, 2, 0, 0], "{outcome}");
    assert_eq!(problems(&home, &outcome), broken);
    let after = home.book(a).await;
    assert_eq!(names(&after["chapters"], "title"), ["Le départ", "Le port"]);
    assert_eq!(names(&after["authors"], "name"), ["Anne Durand"]);
    assert_eq!((&after["cover"], &after["files"]), (&before["cover"], &before["files"]));
    assert_eq!(home.positions().await, [("a".to_owned(), 1500)]);
    let corrected = home.book(b).await;
    assert_eq!(names(&corrected["chapters"], "title"), ["À moi"]);
    assert_eq!(names(&corrected["authors"], "name"), ["Moi"]);
    let people = home.rows("select name, books from person order by name").await;
    assert_eq!(people, [("Anne Durand".to_owned(), 1), ("Moi".to_owned(), 1)]);

    // Once is enough.
    poison_all(&home.root);
    let outcome = home.scan().await;
    assert_eq!(counts(&outcome), [2, 0, 0, 0, 0], "{outcome}");
    assert_eq!(problems(&home, &outcome), broken);
    assert_eq!(home.book(a).await, after);
}

#[tokio::test]
async fn chapters_of_the_file_beside_a_book_leave_with_it() {
    let home = Home::new().await;
    home.add("x/1.m4b", M4B);
    home.add("x/2.m4b", M4B);
    home.scan().await;
    let id = home.id("x").await;
    let own = home.book(id).await["chapters"].clone();
    let four: Vec<_> =
        (0..4).map(|at| json!({ "start": at, "title": format!("{at} h") })).collect();
    let with = json!({ "title": "Le Phare", "chapters": four }).to_string();

    // It leaves, then it stays without them.
    home.add("x/metadata.json", &with);
    home.scan().await;
    assert_eq!(home.book(id).await["chapters"][2]["title"], "2 h");
    fs::remove_file(home.root.join("x/metadata.json")).unwrap();
    home.scan().await;
    assert_eq!(home.book(id).await["chapters"], own);
    home.add("x/metadata.json", &with);
    home.scan().await;
    home.add("x/metadata.json", json!({ "title": "Le Phare" }).to_string());
    home.scan().await;
    assert_eq!(home.book(id).await["chapters"], own);

    // While it has them, no sound is opened for them.
    home.add("x/metadata.json", &with);
    home.scan().await;
    poison(&home.root.join("x/2.m4b"));
    home.add("x/metadata.json", with.replace("2 h", "deux"));
    assert_eq!(problems(&home, &home.scan().await), vec![]);
    assert_eq!(home.book(id).await["chapters"][2]["title"], "deux");
}

/// The chapters inside a file are not known when those beside it leave.
#[tokio::test]
async fn a_refused_file_gives_its_name_and_its_chapters_later() {
    let home = Home::new().await;
    home.add("x/1.m4b", M4B);
    home.add("x/2.mp3", mp3(&[("TIT2", "Milieu")]));
    home.add("x/3.m4b", M4B);
    home.scan().await;
    let id = home.id("x").await;
    let own = home.book(id).await;
    let chapters = [json!({ "start": 0, "title": "Un" }), json!({ "start": 1, "title": "Deux" })];
    home.add("x/metadata.json", json!({ "chapters": chapters }).to_string());
    home.scan().await;
    fs::remove_file(home.root.join("x/metadata.json")).unwrap();
    home.add("x/2.mp3", mp3(&[("TALB", "Un autre livre"), ("TIT2", "Milieu")]));
    settle(&home.root);
    let files = ["x/1.m4b", "x/3.m4b"].map(|name| home.root.join(name));
    if !files.iter().all(|file| refuse(file)) {
        return;
    }
    let outcome = home.scan_now().await;
    let refused = pairs(&[("x/1.m4b", "file_unreadable"), ("x/3.m4b", "file_unreadable")]);
    assert_eq!(problems(&home, &outcome), refused);
    let book = home.book(id).await;
    assert_eq!((&book["title"], book["chapters"].as_array().unwrap().len()), (&own["title"], 2));
    files.iter().for_each(|file| allow(file));
    home.scan_now().await;
    let book = home.book(id).await;
    assert_eq!((&book["title"], &book["chapters"]), (&own["title"], &own["chapters"]));
}

#[tokio::test]
async fn a_cover_inside_a_refused_file_stays() {
    let home = Home::new().await;
    let cover = |title: &str, color: u16| {
        let picture = [&b"\0image/jpeg\0\x03\0"[..], &picture(color, 40)].concat();
        let tags = [frame("TIT2", format!("\x03{title}").as_bytes()), frame("APIC", &picture)];
        with_tag(&tags.concat())
    };
    home.add("x/1.mp3", mp3(&[("TALB", "Le Phare"), ("TIT2", "Un")]));
    home.add("x/2.mp3", cover("Deux", 40));
    // So that no file is opened for its chapters.
    let chapters = json!({ "chapters": [{ "start": 0, "title": "Un" }] });
    home.add("x/metadata.json", chapters.to_string());
    home.scan().await;
    let id = home.id("x").await;
    let before = home.book(id).await["cover"].clone();
    assert_ne!(before, 0);

    // Its date changes, and the share does not let it be read at first.
    let file = home.root.join("x/2.mp3");
    set_date(&file, date(&file) + Duration::from_secs(5));
    if !refuse(&file) {
        return;
    }
    home.scan_now().await;
    assert_eq!(home.book(id).await["cover"], before);
    allow(&file);
    home.scan_now().await;
    assert_eq!(home.book(id).await["cover"], before);

    // Somebody gives the cover back to the files at a wrong moment.
    assert_eq!(home.send_cover(id, picture(90, 90)).await.0, StatusCode::OK);
    let uri = format!("/items/{id}/cover");
    assert_eq!(home.admin(Method::DELETE, &uri, Value::Null).await.0, StatusCode::NO_CONTENT);
    refuse(&file);
    job(&home.server, &scan::BOOK, id, &Stop::default()).await.unwrap();
    allow(&file);
    home.scan_now().await;
    assert_eq!(home.book(id).await["cover"], before);
}

/// The numbers of its tags say more than the names of the files.
#[tokio::test]
async fn a_refused_file_keeps_its_place_when_all_is_read_again() {
    let home = Home::new().await;
    let (first, last) = (home.root.join("x/b.mp3"), home.root.join("x/a.mp3"));
    home.add("x/b.mp3", mp3(&[("TALB", "Le Phare"), ("TRCK", "1")]));
    home.add("x/a.mp3", mp3(&[("TIT2", "Fin"), ("TRCK", "2")]));
    home.scan().await;
    let id = home.id("x").await;
    let files = "select path, position from file order by position";
    let before = home.rows(files).await;
    assert_eq!(before, [("x/b.mp3".to_owned(), 0), ("x/a.mp3".to_owned(), 1)]);
    let title = home.book(id).await["title"].clone();
    for file in [first, last] {
        let uri = format!("/items/{id}/scan");
        assert_eq!(home.admin(Method::POST, &uri, Value::Null).await.0, StatusCode::NO_CONTENT);
        if !refuse(&file) {
            return;
        }
        for _ in 0..2 {
            home.scan_now().await;
            assert_eq!(home.rows(files).await, before);
            assert_eq!(home.book(id).await["title"], title);
        }
        allow(&file);
        assert_eq!(problems(&home, &home.scan_now().await), vec![]);
        assert_eq!(home.rows(files).await, before);
    }
}

/// The names of its files are listed, and nothing else.
#[tokio::test]
async fn a_folder_that_only_gives_names_changes_nothing() {
    let home = Home::new().await;
    home.add("La Mer/1.mp3", PLAIN);
    home.add("Le Phare/1.mp3", mp3(&[("TIT2", "Un")]));
    home.add("Le Phare/CD2/1.mp3", mp3(&[("TIT2", "Deux")]));
    home.scan().await;
    let books = home.books().await;
    let files = "select path, id from file order by path";
    let before = home.rows(files).await;
    for folder in ["La Mer", "Le Phare/CD2"].map(|folder| home.root.join(folder)) {
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o444)).unwrap();
        if fs::metadata(folder.join("1.mp3")).is_ok() {
            return;
        }
    }
    let outcome = home.scan_now().await;
    let unknown = pairs(&[("La Mer", "folder_unreadable"), ("Le Phare", "folder_unreadable")]);
    assert_eq!(problems(&home, &outcome), unknown);
    assert_eq!((home.books().await, home.rows(files).await), (books, before));
    allow(&home.root.join("La Mer"));
    allow(&home.root.join("Le Phare/CD2"));
    assert_eq!(counts(&home.scan_now().await), [2, 0, 0, 0, 0]);
}

/// What it said is known, and stays until it can be read again.
#[tokio::test]
async fn a_metadata_json_that_is_refused_takes_nothing_away() {
    let home = Home::new().await;
    let json = home.root.join("x/metadata.json");
    let chapters = [json!({ "start": 0, "title": "Un" }), json!({ "start": 1, "title": "Deux" })];
    home.add("x/1.mp3", mp3(&[("TALB", "Faux titre"), ("TIT2", "a")]));
    home.add("x/2.mp3", mp3(&[("TALB", "Faux titre"), ("TIT2", "b")]));
    home.add("x/metadata.json", json!({ "title": "Le Phare", "chapters": chapters }).to_string());
    home.scan().await;
    let id = home.id("x").await;
    let before = home.book(id).await;
    let kept = fs::read(home.root.join("x/2.mp3")).unwrap();
    home.add("x/1.mp3", mp3(&[("TALB", "Autre titre"), ("TIT2", "c")]));
    home.add("x/3.mp3", mp3(&[("TALB", "Faux titre"), ("TIT2", "d")]));
    settle(&home.root);
    if !refuse(&json) {
        return;
    }
    let asked = async || {
        home.server
            .app
            .db
            .write(
                move |t| Ok(t.execute("update item set fingerprint = null where id = ?1", [id])?),
            )
            .await
            .unwrap()
    };
    for _ in 0..2 {
        home.scan_now().await;
        let book = home.book(id).await;
        assert_eq!((&book["title"], &book["files"]), (&before["title"], &json!(3)));
        assert_eq!(book["chapters"], before["chapters"]);
        // Also when somebody asks to read all of it again.
        asked().await;
    }
    home.scan_now().await;
    allow(&json);
    // That was not done to the end: this file is opened once more.
    poison(&home.root.join("x/2.mp3"));
    let broken = pairs(&[("x/2.mp3", "file_broken")]);
    assert_eq!(problems(&home, &home.scan_now().await), broken);
    home.add("x/2.mp3", kept);
    settle(&home.root);
    home.scan_now().await;
    let book = home.book(id).await;
    assert_eq!((&book["title"], &book["chapters"]), (&before["title"], &before["chapters"]));

    // Nothing is known of a new book: its tags are better than no name.
    home.add("y/1.mp3", mp3(&[("TALB", "La Mer")]));
    home.add("y/metadata.json", json!({ "title": "Le Puits" }).to_string());
    settle(&home.root);
    refuse(&home.root.join("y/metadata.json"));
    home.scan_now().await;
    assert_eq!(home.book(home.id("y").await).await["title"], "La Mer");
    allow(&home.root.join("y/metadata.json"));
    home.scan_now().await;
    assert_eq!(home.book(home.id("y").await).await["title"], "Le Puits");
}

#[tokio::test]
async fn a_metadata_json_may_not_take_the_memory() {
    let home = Home::new().await;
    let limit = 4 * 1024 * 1024;
    for (folder, size) in [("heavy", limit), ("too heavy", limit + 1)] {
        home.add(&format!("{folder}/1.mp3"), mp3(&[("TALB", "La Mer")]));
        let json = json!({ "title": "Le Phare" }).to_string();
        home.add(&format!("{folder}/metadata.json"), json.clone() + &" ".repeat(size - json.len()));
    }
    let outcome = home.scan().await;
    let refused = pairs(&[("too heavy/metadata.json", "json_broken")]);
    assert_eq!(problems(&home, &outcome), refused);
    assert_eq!(home.book(home.id("heavy").await).await["title"], "Le Phare");
    assert_eq!(home.book(home.id("too heavy").await).await["title"], "La Mer");
}

#[tokio::test]
async fn a_scan_leaves_what_people_corrected() {
    let home = Home::new().await;
    home.add("Le Phare/1.mp3", mp3(&[("TALB", "Le Phare"), ("TPE1", "Anne Durand")]));
    home.scan().await;
    let id = home.id("Le Phare").await;
    let change = json!({ "title": "Le Grand Phare" });
    assert_eq!(home.admin(Method::PATCH, &format!("/items/{id}"), change).await.0, StatusCode::OK);
    let chapters =
        json!([{ "start_ms": 0, "title": "À moi" }, { "start_ms": 100, "title": "Et ça" }]);
    let uri = format!("/items/{id}/chapters");
    assert!(home.admin(Method::PUT, &uri, chapters.clone()).await.0.is_success());

    home.add("Le Phare/1.mp3", mp3(&[("TALB", "Phare"), ("TPE1", "Anne Martin")]));
    home.add("Le Phare/2.mp3", mp3(&[("TALB", "Phare")]));
    home.scan().await;
    let book = home.book(id).await;
    assert_eq!((&book["title"], &book["files"]), (&json!("Le Grand Phare"), &json!(2)));
    assert_eq!(
        (&book["authors"][0]["name"], &book["chapters"]),
        (&json!("Anne Martin"), &chapters)
    );
}

#[tokio::test]
async fn one_book_is_read_again_when_somebody_asks() {
    let home = Home::new().await;
    home.add("Le Phare/1.mp3", PLAIN);
    home.add("La Mer/1.mp3", PLAIN);
    home.scan().await;
    let (phare, mer) = (home.id("Le Phare").await, home.id("La Mer").await);
    let file = home.root.join("Le Phare/1.mp3");
    let before = date(&file);
    poison_all(&home.root);

    let uri = format!("/items/{phare}/scan");
    assert_eq!(home.admin(Method::POST, &uri, Value::Null).await.0, StatusCode::NO_CONTENT);
    assert_eq!(
        home.admin(Method::POST, "/items/99/scan", Value::Null).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        home.rows("select kind, key + 0 from job where kind = 'scan_book'").await,
        [("scan_book".to_owned(), phare)]
    );
    // It is really opened, and is not a sound any more. The other is left alone.
    job(&home.server, &scan::BOOK, phare, &Stop::default()).await.unwrap();
    assert_eq!(home.books().await, [("La Mer".to_owned(), mer)]);
    let uri = format!("/libraries/{}/scan", home.library);
    let outcome = home.admin(Method::GET, &uri, Value::Null).await.1;
    assert_eq!(problems(&home, &outcome), pairs(&[("Le Phare/1.mp3", "file_broken")]));

    // The disk gives the right bytes again. Nothing tells it from outside.
    fs::write(&file, PLAIN).unwrap();
    set_date(&file, before);
    job(&home.server, &scan::BOOK, phare, &Stop::default()).await.unwrap();
    assert_eq!(home.id("Le Phare").await, phare);
    assert_eq!(problems(&home, &home.scan_now().await), vec![]);

    home.add("Le Phare/1.mp3", VBR);
    settle(&home.root);
    job(&home.server, &scan::BOOK, phare, &Stop::default()).await.unwrap();
    assert_eq!(home.id("Le Phare").await, phare);
    let outcome = home.admin(Method::GET, &uri, Value::Null).await.1;
    assert_eq!(problems(&home, &outcome), vec![]);
}

/// Somebody asks while a scan reads the book for another reason, and writes it
/// down after that.
#[tokio::test]
async fn a_request_that_comes_during_a_scan_is_not_lost() {
    let home = Home::new().await;
    home.add("Le Phare/1.mp3", mp3(&[("TALB", "Le Phare")]));
    home.add("Le Phare/2.mp3", PLAIN);
    home.scan().await;
    let covers = home.server.dir.path().join("covers");
    assert!(!covers.exists());
    home.add("Le Phare/cover.jpg", picture(9, 9));
    settle(&home.root);

    // The scan makes the cover once it has read what the database knows. Until
    // then it writes nothing.
    let (sender, first) = tokio::sync::oneshot::channel();
    let app = home.server.app.clone();
    let request = tokio::spawn(async move {
        let work = app.db.write(move |t| {
            sender.send(()).unwrap();
            let end = SystemTime::now() + Duration::from_secs(10);
            while !covers.exists() {
                assert!(SystemTime::now() < end, "the scan does not read the book");
                std::thread::sleep(Duration::from_millis(1));
            }
            Ok(t.execute("update item set fingerprint = null", [])?)
        });
        work.await.unwrap()
    });
    first.await.unwrap();
    let (key, stop) = (home.library.to_string(), Stop::default());
    let task = Task { id: 0, key, payload: Value::Null, stop };
    (scan::LIBRARY.run)(home.server.app.clone(), task).await.unwrap();
    assert_eq!(request.await.unwrap(), 1);

    poison(&home.root.join("Le Phare/2.mp3"));
    let broken = pairs(&[("Le Phare/2.mp3", "file_broken")]);
    assert_eq!(problems(&home, &home.scan().await), broken, "nothing was read again");
    // Once is enough.
    poison(&home.root.join("Le Phare/1.mp3"));
    assert_eq!(problems(&home, &home.scan().await), broken);
}

#[tokio::test]
async fn a_link_never_leaves_the_library() {
    let home = Home::new().await;
    let outside = home.dir.path().join("outside");
    fs::create_dir_all(outside.join("Le Phare")).unwrap();
    for name in ["1.mp3", "cover.jpg", "metadata.json", "notes.txt"] {
        fs::write(outside.join("Le Phare").join(name), PLAIN).unwrap();
    }
    // A book that was there before its folder became a link.
    home.add("Déplacé/1.mp3", VBR);
    home.add("La Mer/1.mp3", mp3(&[("TALB", "La Mer")]));
    home.scan().await;
    let moved = home.id("Déplacé").await;
    home.listen(moved, 77).await;
    fs::rename(home.root.join("Déplacé"), outside.join("Déplacé")).unwrap();

    symlink(outside.join("Déplacé"), home.root.join("Déplacé")).unwrap();
    symlink(outside.join("Le Phare"), home.root.join("Le Phare")).unwrap();
    for name in ["1.mp3", "cover.jpg", "metadata.json", "notes.txt"] {
        symlink(
            outside.join("Le Phare").join(name),
            home.root.join("La Mer").join(format!("{name}~")),
        )
        .unwrap();
    }
    for name in ["2.mp3", "cover.jpg", "metadata.json", "notes.txt"] {
        let target = outside.join("Le Phare").join(name.replace('2', "1"));
        symlink(target, home.root.join("La Mer").join(name)).unwrap();
    }
    symlink("nowhere", home.root.join("Cassé")).unwrap();
    // In circles, and to what the scan finds anyway.
    symlink("..", home.root.join("La Mer/retour")).unwrap();
    symlink("La Mer", home.root.join("Même")).unwrap();
    // Some programs keep the files in a hidden folder, and links beside it.
    home.add(".store/abc/1.mp3", mp3(&[("TALB", "Le Puits")]));
    symlink(".store/abc", home.root.join("Le Puits")).unwrap();

    job(&home.server, &scan::BOOK, moved, &Stop::default()).await.unwrap();
    assert_ne!(home.book(moved).await["missing_at"], Value::Null);
    let outcome = home.scan().await;
    let books = home.books().await;
    assert_eq!(books.iter().map(|b| b.0.as_str()).collect::<Vec<_>>(), ["La Mer", "Le Puits"]);
    assert_eq!(home.book(books[0].1).await["files"], 1);
    let outside =
        ["Déplacé", "La Mer/2.mp3", "La Mer/cover.jpg", "La Mer/metadata.json", "Le Phare"];
    let mut expected: Vec<_> = outside.iter().map(|path| (*path, "link_outside")).collect();
    expected.insert(0, ("Cassé", "broken_link"));
    assert_eq!(problems(&home, &outcome), pairs(&expected));
    // Not lost: its folder may be added to the library.
    assert_eq!((outcome["missing"].clone(), home.positions().await.len()), (json!(1), 1));
    let folders = json!({ "folders": [home.root, home.dir.path().join("outside")] });
    let uri = format!("/libraries/{}", home.library);
    assert_eq!(home.admin(Method::PATCH, &uri, folders).await.0, StatusCode::OK);
    settle(&home.dir.path().join("outside"));
    home.scan().await;
    assert_eq!(home.book(moved).await["missing_at"], Value::Null);
}

fn atom(name: &[u8], content: &[&[u8]]) -> Vec<u8> {
    let content = content.concat();
    [&(content.len() as u32 + 8).to_be_bytes()[..], name, &content].concat()
}

fn numbers(numbers: &[u32]) -> Vec<u8> {
    numbers.iter().flat_map(|number| number.to_be_bytes()).collect()
}

/// A real sound with one more track, which announces this many chapters. All of
/// them have the same title, at the end of the file.
fn many_chapters(count: u32) -> Vec<u8> {
    let (mut at, mut atoms) = (0, Vec::new());
    while at < M4B.len() {
        let size = u32::from_be_bytes(M4B[at..at + 4].try_into().unwrap()) as usize;
        atoms.push(M4B[at..at + size].to_vec());
        at += size;
    }
    let movie = atoms.iter().position(|atom| &atom[4..8] == b"moov").unwrap();
    let content = &atoms[movie][8..];
    let find = |name: &[u8]| content.windows(4).position(|bytes| bytes == name).unwrap();
    let start = find(b"trak") - 4;
    let end = start + u32::from_be_bytes(content[start..start + 4].try_into().unwrap()) as usize;
    // The track of the sound names the one of the chapters.
    let without_reference: Vec<u8> = content[start + 8..end].to_vec();
    let known = without_reference.windows(4).position(|bytes| bytes == b"tref").unwrap() - 4;
    let size = u32::from_be_bytes(without_reference[known..known + 4].try_into().unwrap()) as usize;
    let reference = atom(b"tref", &[&atom(b"chap", &[&numbers(&[77])])]);
    let (before, after) = (&without_reference[..known], &without_reference[known + size..]);
    let sound = atom(b"trak", &[before, &reference, after]);

    let build = |offset: u32| {
        let samples = atom(
            b"stbl",
            &[
                &atom(b"stts", &[&numbers(&[0, 1, count, 1])]),
                &atom(b"stsc", &[&numbers(&[0, 1, 1, count, 1])]),
                &atom(b"stsz", &[&numbers(&[0, 3, count])]),
                &atom(b"stco", &[&numbers(&[0, 1, offset])]),
            ],
        );
        let chapters = atom(
            b"trak",
            &[
                &atom(b"tkhd", &[&numbers(&[7, 0, 0, 77, 0, 1000]), &[0; 60]]),
                &atom(
                    b"mdia",
                    &[
                        &atom(b"mdhd", &[&numbers(&[0, 0, 0, 1000, 1000, 0])]),
                        &atom(b"hdlr", &[&[0; 8], b"text", &[0; 13]]),
                        &atom(b"minf", &[&samples]),
                    ],
                ),
            ],
        );
        let movie = atom(b"moov", &[&content[..start], &sound, &content[end..], &chapters]);
        let mut all = atoms.clone();
        all.push(Vec::new());
        // The sound stays where it was: only the end of the file moves.
        all.remove(atoms.iter().position(|atom| &atom[4..8] == b"moov").unwrap());
        all.push(movie);
        all.concat()
    };
    let titles = build(0).len() as u32 + 8;
    // The reader looks two bytes further than the last one.
    let title = [0, 1, b'a'].repeat(count as usize + 1);
    [build(titles), atom(b"free", &[&title])].concat()
}

#[tokio::test]
async fn a_crafted_file_does_not_take_the_memory() {
    let home = Home::new().await;
    home.add("Juste/a.m4b", many_chapters(300));
    // Read whole, they would be cut to ten thousand and shown. The short list
    // of the same file is still good.
    home.add("Trop/a.m4b", many_chapters(200_000));
    // The largest picture that is read has 40 million points.
    let mut png = Vec::new();
    let mut encoder = png::Encoder::new(&mut png, 8000, 5001);
    encoder.set_color(png::ColorType::Grayscale);
    encoder.set_depth(png::BitDepth::One);
    encoder.write_header().unwrap().write_image_data(&vec![0; 1000 * 5001]).unwrap();
    home.add("Trop/cover.png", &png);
    // Each of its rows takes a megabyte.
    let mut wide = Vec::new();
    let mut encoder = png::Encoder::new(&mut wide, 120_000, 2);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Sixteen);
    encoder.write_header().unwrap().write_image_data(&vec![0; 120_000 * 8 * 2]).unwrap();
    home.add("Large/a.mp3", VBR);
    home.add("Large/cover.png", &wide);
    // A picture so large that it is not read hides nothing else.
    let mut poster = M4B.to_vec();
    let cover = atom(b"covr", &[&atom(b"data", &[&numbers(&[13, 0]), &vec![0xff; 20 << 20]])]);
    let find = |name: &[u8], file: &[u8]| file.windows(4).position(|b| b == name).unwrap();
    for name in [b"moov", b"udta", b"meta", b"ilst"] {
        let at = find(name, &poster) - 4;
        let size = u32::from_be_bytes(poster[at..at + 4].try_into().unwrap()) + cover.len() as u32;
        poster[at..at + 4].copy_from_slice(&size.to_be_bytes());
    }
    let at = find(b"ilst", &poster) + 4;
    poster.splice(at..at, cover);
    home.add("Affiche/a.m4b", poster);
    // A picture of more than 10 MiB, in a file and in a tag.
    home.add("Lourd/a.mp3", PLAIN);
    let mut heavy = picture(10, 10);
    heavy.resize(10 * 1024 * 1024 + 1, 0);
    home.add("Lourd/cover.jpg", &heavy);
    let tag = [
        frame("TALB", b"\x03Un titre"),
        frame("APIC", &[b"\0image/jpeg\0\x03\0", &heavy[..]].concat()),
    ];
    home.add("Tag/a.mp3", with_tag(&tag.concat()));

    let outcome = home.scan().await;
    assert_eq!(
        problems(&home, &outcome),
        pairs(&[("Lourd/cover.jpg", "cover_broken"), ("Tag/a.mp3", "cover_broken")])
    );
    let chapters = |book: Value| book["chapters"].as_array().unwrap().len();
    assert_eq!(chapters(home.book(home.id("Juste").await).await), 300);
    assert_eq!(chapters(home.book(home.id("Affiche").await).await), 2);
    assert_eq!(home.book(home.id("Large").await).await["color"], "");
    let book = home.book(home.id("Trop").await).await;
    assert_eq!(
        (&book["duration_ms"], &book["color"], chapters(book.clone())),
        (&json!(2000), &json!(""), 2)
    );
    // The page gets the picture as it is.
    let uri = format!("/api/v1/items/{}/cover?size=small", book["id"]);
    let cover = home.server.send(Method::GET, &uri, &[], None).await;
    assert_eq!(
        (cover.headers["content-type"].to_str().unwrap(), &cover.body[..]),
        ("image/png", &png[..])
    );
    let tag = home.book(home.id("Tag").await).await;
    assert_eq!((&tag["title"], &tag["cover"]), (&json!("Un titre"), &json!(0)));
}

#[tokio::test]
async fn only_an_administrator_touches_the_libraries() {
    let home = Home::new().await;
    home.add("Le Phare/1.m4b", M4B);
    home.scan().await;
    let (library, item) = (home.library, home.id("Le Phare").await);
    let (library, item) = (format!("/libraries/{library}"), format!("/items/{item}"));
    for (method, uri) in [
        (Method::POST, "/libraries".to_owned()),
        (Method::GET, library.clone()),
        (Method::PATCH, library.clone()),
        (Method::DELETE, library.clone()),
        (Method::GET, format!("{library}/scan")),
        (Method::POST, format!("{library}/scan")),
        (Method::GET, "/folders?path=/".to_owned()),
        (Method::POST, format!("{item}/scan")),
        (Method::PUT, format!("{item}/cover")),
        (Method::DELETE, format!("{item}/cover")),
    ] {
        let uri = format!("/api/v1{uri}");
        let answer = home.server.send(method.clone(), &uri, &[], None).await;
        assert_eq!(answer.status, StatusCode::FORBIDDEN, "{method} {uri}");
    }
    let cover = home.server.send(Method::GET, &format!("/api/v1{item}/cover"), &[], None).await;
    assert_eq!(cover.status, StatusCode::OK);
}

/// The library gets another folder while a scan reads a book of the first one.
#[tokio::test]
async fn a_scan_writes_nothing_in_a_folder_that_it_did_not_read() {
    let home = Home::new().await;
    home.add("Le Phare/1.mp3", PLAIN);
    home.add("Le Phare/cover.jpg", picture(9, 9));
    settle(&home.root);
    let covers = home.server.dir.path().join("covers");
    let (sender, first) = tokio::sync::oneshot::channel();
    let app = home.server.app.clone();
    let change = tokio::spawn(async move {
        let work = app.db.write(move |t| {
            sender.send(()).unwrap();
            let end = SystemTime::now() + Duration::from_secs(10);
            while !covers.exists() {
                assert!(SystemTime::now() < end, "the scan does not read the book");
                std::thread::sleep(Duration::from_millis(1));
            }
            t.execute("delete from library_folder", [])?;
            let new = "insert into library_folder (library_id, path) values (1, '/elsewhere')";
            Ok(t.execute(new, [])?)
        });
        work.await.unwrap()
    });
    first.await.unwrap();
    let (key, stop) = (home.library.to_string(), Stop::default());
    let task = Task { id: 0, key, payload: Value::Null, stop };
    (scan::LIBRARY.run)(home.server.app.clone(), task).await.unwrap();
    assert_eq!(change.await.unwrap(), 1);
    assert_eq!(home.books().await, []);
}

#[tokio::test]
async fn a_library_is_made_of_folders() {
    let home = Home::new().await;
    let folder = |name: &str| {
        let folder = home.dir.path().join(name);
        fs::create_dir_all(&folder).unwrap();
        folder.to_str().unwrap().to_owned()
    };
    let (root, second) = (home.root.to_str().unwrap().to_owned(), folder("second"));
    let (inside, above) = (folder("books/inside"), folder("."));
    symlink(&home.root, home.dir.path().join("link")).unwrap();
    let (link, file) = (folder("link"), format!("{second}/file"));
    fs::write(&file, "").unwrap();

    let create = async |name: &str, folders: Value| {
        home.admin(Method::POST, "/libraries", json!({ "name": name, "folders": folders })).await
    };
    let (bad, conflict) = (StatusCode::BAD_REQUEST, StatusCode::CONFLICT);
    let many: Vec<_> = (0..21).map(|number| format!("/{number}")).collect();
    for (name, folders, expected) in [
        ("", json!([second]), bad),
        (&*"a".repeat(101), json!([second]), bad),
        ("B", json!([]), bad),
        ("B", json!(many), bad),
        ("B", json!(["relative"]), bad),
        ("B", json!([format!("{second}/../second")]), bad),
        ("B", json!([format!("{second}/absent")]), bad),
        ("B", json!([file]), bad),
        ("B", json!([format!("/{}", "a".repeat(5000))]), bad),
        ("B", json!([format!("{second}\0")]), bad),
        ("B", json!([root]), conflict),
        ("B", json!([second, root]), conflict),
        ("B", json!([inside]), conflict),
        ("B", json!([above]), conflict),
        ("B", json!([link]), conflict),
        ("B", json!([second, second]), conflict),
    ] {
        let (status, answer) = create(name, folders.clone()).await;
        assert_eq!(status, expected, "{name} {folders}: {answer}");
    }

    let (status, library) = create("  Contes  ", json!([format!("{second}/")])).await;
    assert_eq!(status, StatusCode::CREATED);
    let id = library["id"].as_i64().unwrap();
    let expected = json!({ "id": id, "name": "Contes", "folders": [second], "scanned_at": null });
    assert_eq!(library, expected);
    // Its scan waits already.
    let jobs = home.rows("select key, run_at <= created_at from job where kind = 'scan'").await;
    assert!(jobs.contains(&(id.to_string(), 1)), "{jobs:?}");

    let uri = format!("/libraries/{id}");
    assert_eq!(home.admin(Method::GET, &uri, Value::Null).await, (StatusCode::OK, expected));
    let change = json!({ "name": "Histoires", "folders": [second, folder("third")] });
    let (status, changed) = home.admin(Method::PATCH, &uri, change).await;
    assert_eq!((status, changed["folders"].as_array().unwrap().len()), (StatusCode::OK, 2));
    // A disk that is away today does not stop a new name.
    fs::remove_dir(folder("third")).unwrap();
    let (status, _) = home.admin(Method::PATCH, &uri, changed_name(&changed, "Le soir")).await;
    assert_eq!(status, StatusCode::OK);
    let (status, answer) = home.admin(Method::PATCH, &uri, json!({ "folders": [root] })).await;
    assert_eq!(status, conflict, "{answer}");
    for (method, uri) in [
        (Method::GET, "/libraries/99"),
        (Method::PATCH, "/libraries/99"),
        (Method::DELETE, "/libraries/99"),
        (Method::GET, "/libraries/99/scan"),
        (Method::POST, "/libraries/99/scan"),
    ] {
        let body = if method == Method::PATCH { json!({ "name": "x" }) } else { Value::Null };
        assert_eq!(home.admin(method, uri, body).await.0, StatusCode::NOT_FOUND, "{uri}");
    }
}

fn changed_name(library: &Value, name: &str) -> Value {
    json!({ "name": name, "folders": library["folders"] })
}

#[tokio::test]
async fn two_libraries_never_get_the_same_folder() {
    let home = Home::new().await;
    let folder = home.dir.path().join("shared");
    fs::create_dir(&folder).unwrap();
    let create = |name: &str| {
        home.admin(Method::POST, "/libraries", json!({ "name": name, "folders": [folder] }))
    };
    let (a, b, c) = tokio::join!(create("a"), create("b"), create("c"));
    let mut answers = [a.0, b.0, c.0];
    answers.sort();
    assert_eq!(answers, [StatusCode::CREATED, StatusCode::CONFLICT, StatusCode::CONFLICT]);
}

#[tokio::test]
async fn a_folder_that_leaves_a_library_takes_no_position_away() {
    let home = Home::new().await;
    home.add("Le Phare/1.mp3", PLAIN);
    home.scan().await;
    let id = home.id("Le Phare").await;
    home.listen(id, 12).await;
    let other = home.dir.path().join("other");
    fs::create_dir(&other).unwrap();
    let uri = format!("/libraries/{}", home.library);
    let set = async |folder: &Path| {
        let change = json!({ "folders": [folder] });
        assert_eq!(home.admin(Method::PATCH, &uri, change).await.0, StatusCode::OK);
    };
    set(&other).await;
    assert!(home.book(id).await["missing_at"].is_number());
    home.scan().await;
    assert_eq!(home.positions().await.len(), 1);
    set(&home.root).await;
    home.scan().await;
    assert_eq!(home.id("Le Phare").await, id);

    // Removing the library is another thing: somebody has to say it. Each of
    // these is enough.
    let run = async |sql: String| {
        home.server.app.db.write(move |t| Ok(t.execute_batch(&sql)?)).await.unwrap();
    };
    let left_by_people = [
        ("progress (user_id, item_id, position_ms, listened_at, started_at)", "1, 1, 1"),
        ("listening (user_id, item_id, started_at, updated_at, from_ms, to_ms)", "1, 1, 1, 1"),
        ("bookmark (user_id, item_id, position_ms, created_at)", "1, 1"),
        ("list_item (list_id, item_id, position)", "1"),
    ];
    let list = "insert into list values (2, 2, 'À lire', 0, 0, 1, 1)";
    run(format!("delete from progress; {list}")).await;
    for (table, values) in left_by_people {
        run(format!("insert into {table} values (2, {id}, {values})")).await;
        let (status, answer) = home.admin(Method::DELETE, &uri, Value::Null).await;
        assert_eq!(status, StatusCode::CONFLICT, "{table} {answer}");
        assert_eq!(home.id("Le Phare").await, id);
        run(format!("delete from {}", table.split(' ').next().unwrap())).await;
    }
    home.listen(id, 12).await;
    let uri = format!("{uri}?lose_positions=true");
    assert_eq!(home.admin(Method::DELETE, &uri, Value::Null).await.0, StatusCode::NO_CONTENT);
    for table in ["item", "library", "library_folder", "file", "progress", "person", "series"] {
        let sql = format!("select count(*) from {table}");
        let count = home
            .server
            .app
            .db
            .read(move |c| Ok(c.query_row(&sql, [], |row| row.get::<_, i64>(0))?));
        assert_eq!(count.await.unwrap(), 0_i64, "{table}");
    }
    // A scan that was already waiting finds nothing to do.
    job(&home.server, &scan::LIBRARY, home.library, &Stop::default()).await.unwrap();
    job(&home.server, &scan::BOOK, id, &Stop::default()).await.unwrap();
    assert_eq!(home.rows("select key, value from setting where key like 'scan.%'").await, []);
}

#[tokio::test]
async fn a_library_is_never_in_the_data_folder() {
    let home = Home::new().await;
    let data = home.server.dir.path();
    fs::create_dir_all(data.join("covers")).unwrap();
    symlink(data, home.dir.path().join("link")).unwrap();
    for folder in [data.to_owned(), data.join("covers"), home.dir.path().join("link/covers")] {
        let new = json!({ "name": "Livres", "folders": [folder] });
        let (status, answer) = home.admin(Method::POST, "/libraries", new).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(answer["error"], "this folder is where the server keeps its data");
        let uri = format!("/libraries/{}", home.library);
        let change = home.admin(Method::PATCH, &uri, json!({ "folders": [folder] })).await;
        assert_eq!(change.0, StatusCode::BAD_REQUEST);
    }
    // One that leads there later is not read.
    fs::write(data.join("covers/1.mp3"), PLAIN).unwrap();
    settle(&data.join("covers"));
    fs::remove_dir(&home.root).unwrap();
    symlink(data.join("covers"), &home.root).unwrap();
    let outcome = home.scan_now().await;
    assert_eq!(counts(&outcome), [0; 5]);
    assert_eq!(problems(&home, &outcome), pairs(&[("", "folder_unreadable")]));
}

/// A home whose library holds the data folder of the server.
async fn above_the_data() -> Home {
    let mut home = Home::new().await;
    home.server.app.data_dir = home.root.join("chapiton").into();
    fs::create_dir_all(home.root.join("chapiton/covers")).unwrap();
    home
}

#[tokio::test]
async fn a_scan_never_enters_the_data_folder() {
    let mut home = above_the_data().await;
    home.add("chapiton/covers/1.mp3", PLAIN);
    home.add("chapiton/2.mp3", PLAIN);
    // The same name elsewhere is a book like the others.
    home.add("Anne Durand/chapiton/1.mp3", PLAIN);
    symlink("chapiton/covers", home.root.join("lien")).unwrap();
    symlink("chapiton/2.mp3", home.root.join("lien.mp3")).unwrap();
    symlink("../../chapiton/2.mp3", home.root.join("Anne Durand/chapiton/2.mp3")).unwrap();
    let outcome = home.scan().await;
    assert_eq!((outcome["added"].clone(), problems(&home, &outcome)), (json!(1), vec![]));
    assert_eq!(home.book(home.id("Anne Durand/chapiton").await).await["files"], 1);
    // A link leads into other hidden folders, but not into this one.
    home.rename("chapiton", ".chapiton");
    home.server.app.data_dir = home.root.join(".chapiton").into();
    symlink(".chapiton", home.root.join("caché")).unwrap();
    assert_eq!(counts(&home.scan().await)[..2], [1, 0]);
}

#[tokio::test]
async fn folders_are_shown_one_level_at_a_time() {
    let home = above_the_data().await;
    for name in ["10", "9", "Été", ".hidden", "@eaDir"] {
        fs::create_dir(home.root.join(name)).unwrap();
    }
    fs::write(home.root.join("file.mp3"), PLAIN).unwrap();
    symlink("9", home.root.join("lien")).unwrap();
    symlink("nowhere", home.root.join("cassé")).unwrap();

    let router = http::router(home.server.app.clone(), Vec::new());
    let list = async |path: &str| {
        let request = Request::get(format!("/api/v1/folders?path={path}"))
            .header("host", "127.0.0.1:7733")
            .header("authorization", format!("Bearer {}", home.server.admin));
        let answer = router.clone().oneshot(request.body(Body::empty()).unwrap()).await.unwrap();
        let (status, body) = (answer.status(), answer.into_body().collect().await.unwrap());
        (status, serde_json::from_slice::<Value>(&body.to_bytes()).unwrap())
    };
    let root = home.root.to_str().unwrap();
    // Without the data folder, which is there.
    let expected = json!({
        "path": root, "parent": home.root.parent().unwrap(),
        "folders": ["9", "10", "Été", "lien"], "more": false,
    });
    assert_eq!(list(root).await, (StatusCode::OK, expected));
    for (path, status) in [
        (format!("{root}/chapiton"), StatusCode::NOT_FOUND),
        (format!("{root}/chapiton/covers"), StatusCode::NOT_FOUND),
        (format!("{root}/absent"), StatusCode::NOT_FOUND),
        (format!("{root}/file.mp3"), StatusCode::NOT_FOUND),
        (format!("{root}/../books"), StatusCode::BAD_REQUEST),
        ("books".to_owned(), StatusCode::BAD_REQUEST),
    ] {
        assert_eq!(list(&path).await.0, status, "{path}");
    }
    let top = list("").await.1;
    assert_eq!((&top["path"], &top["parent"]), (&json!("/"), &Value::Null));

    let many = home.root.join("9");
    (0..505).for_each(|number| fs::create_dir(many.join(number.to_string())).unwrap());
    let all = list(many.to_str().unwrap()).await.1;
    let folders = all["folders"].as_array().unwrap();
    // The first ones, whatever the order of the disk.
    assert_eq!((folders.len(), &folders[499], &all["more"]), (500, &json!("499"), &json!(true)));
}

#[tokio::test]
async fn a_cover_is_shown_and_kept_by_the_browser() {
    let home = Home::new().await;
    home.add("Le Phare/1.m4b", M4B);
    home.add("La Mer/1.mp3", VBR);
    home.add("La Mer/Folder.JPG", picture(900, 600));
    home.scan().await;
    let (phare, mer) = (home.id("Le Phare").await, home.id("La Mer").await);
    let get = async |uri: String, headers: &[(&str, &str)]| {
        home.server.send(Method::GET, &format!("/api/v1/items/{uri}"), headers, None).await
    };
    let book = home.book(mer).await;
    let number = book["cover"].as_i64().unwrap();
    let color = book["color"].as_str().unwrap();
    assert!(color.starts_with("#c") && color.len() == 7, "{color} is not the red of the picture");

    let whole = get(format!("{mer}/cover?v={number}"), &[]).await;
    assert_eq!((whole.status, &whole.body[..]), (StatusCode::OK, &picture(900, 600)[..]));
    let header = |name: &str| whole.headers[name].to_str().unwrap();
    assert_eq!(header("content-type"), "image/jpeg");
    assert_eq!(header("cache-control"), "private, max-age=31536000, immutable");
    assert_eq!(header("x-content-type-options"), "nosniff");
    // An old number may show another picture tomorrow.
    let old = get(format!("{mer}/cover?v=1"), &[]).await;
    assert_eq!(old.headers["cache-control"], "private, no-cache");

    let small = get(format!("{mer}/cover?size=small&v={number}"), &[]).await;
    let mut decoder = jpeg_decoder::Decoder::new(&small.body[..]);
    decoder.read_info().unwrap();
    let size = decoder.info().map(|info| (info.width, info.height));
    assert_eq!(size, Some((400, 266)));
    assert!(small.body.len() < whole.body.len());
    let date = small.headers["last-modified"].to_str().unwrap();
    let same = get(format!("{mer}/cover?size=small"), &[("if-modified-since", date)]).await;
    assert_eq!(same.status, StatusCode::NOT_MODIFIED);

    // The one inside the file.
    assert_eq!(get(format!("{phare}/cover"), &[]).await.status, StatusCode::OK);
    assert_eq!(get("99/cover".to_owned(), &[]).await.status, StatusCode::NOT_FOUND);
    assert_eq!(get(format!("{mer}/cover?size=huge"), &[]).await.status, StatusCode::BAD_REQUEST);

    // The picture leaves the folder: the next scan sees it.
    fs::remove_file(home.root.join("La Mer/Folder.JPG")).unwrap();
    home.scan().await;
    assert_eq!(home.book(mer).await["cover"], 0);
    assert_eq!(get(format!("{mer}/cover"), &[]).await.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_person_chooses_a_cover() {
    let home = Home::new().await;
    home.add("Le Phare/1.m4b", M4B);
    home.scan().await;
    let id = home.id("Le Phare").await;
    let first = home.book(id).await["cover"].clone();

    let (status, answer) = home.send_cover(id, picture(30, 50)).await;
    let book = home.book(id).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(answer, json!({ "cover": book["cover"], "color": book["color"] }));
    assert_ne!(book["cover"], first);
    assert_eq!(book["edited"], json!(["cover"]));

    let mut heavy = picture(10, 10);
    heavy.resize(10 * 1024 * 1024 + 1, 0);
    let bad = StatusCode::BAD_REQUEST;
    for picture in [heavy, Vec::new(), b"<svg onload='alert(1)'/>".to_vec()] {
        assert_eq!(home.send_cover(id, picture).await.0, bad);
    }
    assert_eq!(home.send_cover(99, picture(1, 1)).await.0, StatusCode::NOT_FOUND);
    // One that cannot be decoded is shown as it is.
    let webp = b"RIFF\x04\0\0\0WEBPVP8 ".to_vec();
    assert_eq!(home.send_cover(id, webp.clone()).await.0, StatusCode::OK);
    let uri = format!("/api/v1/items/{id}/cover?size=small");
    let shown = home.server.send(Method::GET, &uri, &[], None).await;
    assert_eq!(
        (shown.headers["content-type"].to_str().unwrap(), &shown.body[..]),
        ("image/webp", &webp[..])
    );
    assert_eq!(home.send_cover(id, picture(30, 50)).await.0, StatusCode::OK);
    // Nothing is left of those that were refused.
    let files = fs::read_dir(home.server.dir.path().join("covers")).unwrap();
    let names = files.map(|file| file.unwrap().file_name().into_string().unwrap());
    assert_eq!(names.filter(|name| name.ends_with(".new")).count(), 0);

    // The scan leaves it, until somebody gives it back.
    home.add("Le Phare/cover.jpg", picture(60, 60));
    home.scan().await;
    assert_eq!(home.book(id).await["cover"], book["cover"]);
    let uri = format!("/items/{id}/cover");
    assert_eq!(home.admin(Method::DELETE, &uri, Value::Null).await.0, StatusCode::NO_CONTENT);
    assert_eq!(home.book(id).await["edited"], json!([]));
    job(&home.server, &scan::BOOK, id, &Stop::default()).await.unwrap();
    let last = home.book(id).await["cover"].clone();
    assert!(last != book["cover"] && last != 0, "{last}");
}

#[tokio::test]
async fn a_cover_that_is_lost_is_made_again() {
    let home = Home::new().await;
    home.add("Le Phare/1.m4b", M4B);
    home.add("La Mer/1.mp3", mp3(&[("TIT2", "La Mer")]));
    home.add("La Mer/cover.jpg", picture(9, 9));
    home.scan().await;
    let (phare, mer) = (home.id("Le Phare").await, home.id("La Mer").await);
    let (book, other) = (home.book(phare).await, home.book(mer).await);

    // A backup came back, and its pictures are not there any more.
    let number = book["cover"].as_i64().unwrap();
    let covers = home.server.dir.path().join("covers");
    fs::remove_file(covers.join(format!("{number:x}"))).unwrap();
    let uri = format!("/api/v1/items/{phare}/cover");
    assert_eq!(home.server.get(&uri).await.0, StatusCode::NOT_FOUND);
    // Only the files of this book are read again.
    poison_all(&home.root.join("La Mer"));
    let outcome = home.scan().await;
    assert_eq!((counts(&outcome), problems(&home, &outcome)), ([2, 0, 1, 0, 0], vec![]));
    assert_eq!(home.server.get(&uri).await.0, StatusCode::OK);
    assert_eq!(home.book(phare).await["cover"], book["cover"]);
    assert_eq!(home.book(mer).await, other);
}

#[tokio::test]
async fn covers_that_cannot_be_looked_at_are_not_lost() {
    let home = Home::new().await;
    home.add("Le Phare/1.m4b", M4B);
    home.scan().await;
    let id = home.id("Le Phare").await;
    assert_eq!(home.send_cover(id, picture(30, 50)).await.0, StatusCode::OK);
    let before = home.book(id).await;
    let covers = home.server.dir.path().join("covers");
    // Some file servers put a folder of their own in each folder.
    fs::create_dir(covers.join("@eaDir")).unwrap();
    make_older(&covers.join("@eaDir"), 90_000);
    home.scan().await;
    if refuse(&covers) {
        let done = job(&home.server, &scan::LIBRARY, home.library, &Stop::default()).await;
        assert!(matches!(done, Err(Error::Io(_))));
    }
    allow(&covers);
    home.scan_now().await;
    assert_eq!(home.book(id).await, before);
}

#[tokio::test]
async fn the_first_library_is_made_at_the_start() {
    let server = Server::start().await;
    let dir = TempDir::new().unwrap();
    let books = dir.path().join("Mes livres");
    scan::start(&server.app, Some(books.clone())).await;
    let libraries = async || server.get("/api/v1/libraries").await.1["libraries"].clone();
    let count = async || {
        let count = server
            .app
            .db
            .read(|c| Ok(c.query_row("select count(*) from library", [], |r| r.get::<_, i64>(0))?));
        count.await.unwrap()
    };
    // Its folder does not exist: the page says it, and the next scan finds the books.
    assert_eq!(count().await, 1_i64, "{}", libraries().await);
    job(&server, &scan::LIBRARY, 1, &Stop::default()).await.unwrap();
    let uri = "/api/v1/libraries/1/scan";
    let problems =
        async || server.call(&server.admin, Method::GET, uri, None).await.1["problems"].clone();
    let expected = json!([{ "path": books, "reason": "folder_unreadable" }]);
    assert_eq!(problems().await, expected);
    fs::create_dir(&books).unwrap();
    job(&server, &scan::LIBRARY, 1, &Stop::default()).await.unwrap();
    assert_eq!(problems().await, json!([]));

    scan::start(&server.app, Some(books.clone())).await;
    scan::start(&server.app, Some(books.clone())).await;
    scan::start(&server.app, None).await;
    assert_eq!(count().await, 1);
    let (_, library) = server.call(&server.admin, Method::GET, "/api/v1/libraries/1", None).await;
    assert_eq!((&library["name"], &library["folders"]), (&json!("Mes livres"), &json!([books])));

    // One scan waits and no more, whatever happened to the others.
    let jobs = async || {
        let read = server.app.db.read(|c| {
            let sql = "select group_concat(key), min(run_at) from job where kind = 'scan'";
            Ok(c.query_row(sql, [], |row| {
                Ok((row.get::<_, Option<String>>(0)?, row.get::<_, Option<i64>>(1)?))
            })?)
        });
        read.await.unwrap()
    };
    let first = jobs().await;
    assert_eq!(first.0.as_deref(), Some("1"));
    // The runner asks each time that it looks at the queue.
    let plan = |t: &rusqlite::Transaction| {
        let before = t.total_changes();
        scan::plan(t)?;
        Ok(t.total_changes() - before)
    };
    assert_eq!(server.app.db.write(plan).await.unwrap(), 0);
    assert_eq!(jobs().await, first, "the one that waits is not put off");
    server.app.db.write(|t| Ok(t.execute("delete from job", [])?)).await.unwrap();
    assert_eq!(server.app.db.write(plan).await.unwrap(), 1);
    assert_eq!(server.app.db.write(plan).await.unwrap(), 0);
    let (names, at) = jobs().await;
    assert_eq!(names.as_deref(), Some("1"));
    let hours = (at.unwrap() - chapiton::app::now_ms()) as f64 / 3_600_000.0;
    assert!((5.9..=6.0).contains(&hours), "{hours}");
    // Nobody knows what changed while the server was stopped.
    scan::start(&server.app, None).await;
    let (names, at) = jobs().await;
    assert_eq!(names.as_deref(), Some("1"));
    assert!(at.unwrap() <= chapiton::app::now_ms());
}

#[tokio::test]
async fn a_change_in_a_folder_queues_a_scan() {
    let home = Home::new().await;
    home.add("Anne Durand/Le Phare/1.mp3", PLAIN);
    scan::start(&home.server.app, None).await;
    // It learns which folders to watch, and looks again at once if they are new.
    home.scan().await;
    assert_eq!(home.next_scan().await, 1);
    home.scan().await;
    assert_eq!(home.next_scan().await, 6 * 60);

    // A new book, then a new file in a book.
    for path in ["Anne Durand/La Mer/1.mp3", "Anne Durand/Le Phare/2.mp3"] {
        home.add(path, VBR);
        let end = SystemTime::now() + Duration::from_secs(20);
        while home.next_scan().await > 1 {
            assert!(SystemTime::now() < end, "nothing said that {path} came");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        home.scan().await;
        home.scan().await;
    }
}

const DONE: &str = "select count(*) = 1 from job where kind = 'scan' and state = 'done'";

#[tokio::test]
async fn a_scan_that_somebody_cancels_comes_back() {
    let home = Home::new().await;
    let app = home.server.app.clone();
    home.add("Le Phare/1.mp3", PLAIN);
    settle(&home.root);
    scan::start(&app, None).await;
    jobs::start(&app);
    until(&app, DONE).await;
    let is_planned = "select count(*) = 1 from job where kind = 'scan' and state = 'queued'";
    until(&app, is_planned).await;

    let next = home.rows("select key, id from job where kind = 'scan' and state = 'queued'").await;
    let uri = format!("/jobs/{}", next[0].1);
    let status = home.admin(Method::DELETE, &uri, Value::Null).await.0;
    assert_eq!(status, StatusCode::NO_CONTENT);
    until(&app, is_planned).await;
    assert_eq!(home.next_scan().await, 6 * 60);
}

/// A server that starts again by itself must not do it for ever because of one
/// file: after three times it has some hours.
#[test]
fn a_scan_that_crashes_the_server_is_given_up() {
    static RUNS: AtomicU64 = AtomicU64::new(0);
    static CRASH: Kind = Kind {
        name: "scan",
        heavy: true,
        timeout: Duration::from_secs(60),
        attempts: 3,
        run: |_, _| {
            RUNS.fetch_add(1, Ordering::Relaxed);
            Box::pin(std::future::pending())
        },
    };
    let runtime = || Builder::new_current_thread().enable_all().build().unwrap();
    let first = runtime();
    let home = first.block_on(Home::new());
    let data = home.server.dir.path();
    // What the runner deals with as soon as it starts.
    let is_done = "select count(*) = 0 from job where kind = 'scan'
         and (state = 'running' or state = 'queued' and run_at <= unixepoch('subsec') * 1000)";
    let start = async || {
        let app = App::new(Db::open(&data.join("test.db")).unwrap().0, data);
        scan::start(&app, None).await;
        let (kinds, pause) = (vec![&CRASH].leak(), Duration::ZERO);
        jobs::start_with(&app, Rules { kinds, pause, ..Rules::default() });
        loop {
            let read = app.db.read(move |c| Ok(c.query_row(is_done, [], |row| row.get(0))?));
            let is_done: bool = read.await.unwrap();
            let runs = RUNS.swap(0, Ordering::Relaxed);
            if is_done || runs > 0 {
                return runs;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    };
    // Each one ends without a word when its runtime is dropped.
    let starts: Vec<_> = (0..12).map(|_| runtime().block_on(start())).collect();
    assert_eq!(starts, [1, 1, 1, 0, 1, 1, 1, 0, 1, 1, 1, 0]);

    // The other libraries do not wait for that one.
    let due = first.block_on(async {
        let sql = "insert into library (id, name, created_at) values (100, 'Autres', 1);
             delete from job;
             insert into job (kind, key, state, attempts, run_at, created_at)
             select 'scan', id, 'running', 1, 0, 0 from library where id <> 100";
        home.server.app.db.write(|t| Ok(t.execute_batch(sql)?)).await.unwrap();
        scan::start(&home.server.app, None).await;
        home.rows("select key, 1 from job where state = 'queued'").await
    });
    assert_eq!(due, [("100".to_owned(), 1)]);
}

/// The backup has no picture, and the disk went on without it.
#[tokio::test]
async fn a_restore_is_followed_by_a_scan() {
    let mut home = Home::new().await;
    let app = home.server.app.clone();
    home.add("Le Phare/1.mp3", mp3(&[("TALB", "Le Phare")]));
    home.add("Le Phare/cover.jpg", picture(20, 20));
    home.add("Les Dunes/1.m4b", M4B);
    home.add("La Mer/1.mp3", VBR);
    settle(&home.root);
    scan::start(&app, None).await;
    jobs::start(&app);
    until(&app, DONE).await;
    let (phare, dunes) = (home.id("Le Phare").await, home.id("Les Dunes").await);
    let mer = home.id("La Mer").await;
    home.listen(phare, 700).await;
    home.listen(mer, 300).await;
    let covers = [home.book(phare).await["cover"].clone(), home.book(dunes).await["cover"].clone()];
    assert!(covers.iter().all(|cover| *cover != 0), "{covers:?}");
    let (status, backup) = home.admin(Method::POST, "/backups", Value::Null).await;
    assert_eq!(status, StatusCode::CREATED, "{backup}");

    let uri = format!("/libraries/{}?lose_positions=true", home.library);
    assert_eq!(home.admin(Method::DELETE, &uri, Value::Null).await.0, StatusCode::NO_CONTENT);
    fs::remove_dir_all(home.server.dir.path().join("covers")).unwrap();
    home.rename("Le Phare", "Anne Durand/Le Phare");
    fs::remove_dir_all(home.root.join("La Mer")).unwrap();
    home.add("Le Givre/1.mp3", mp3(&[("TALB", "Le Givre")]));
    settle(&home.root);

    let uri = format!("/backups/{}/restore", backup["name"].as_str().unwrap());
    let (status, answer) = home.admin(Method::POST, &uri, Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let sessions = app.db.write(|t| {
        let session = |user| accounts::create_session(t, user, "");
        Ok((session(ADMIN)?, session(LISTENER)?))
    });
    (home.server.admin, home.server.listener) = sessions.await.unwrap();
    // Not in six hours. Until then a picture is not there, and that is all.
    let end = SystemTime::now() + Duration::from_secs(10);
    for item in [phare, dunes] {
        let uri = format!("/api/v1/items/{item}/cover");
        loop {
            let status = home.server.get(&uri).await.0;
            if status == StatusCode::OK {
                break;
            }
            assert_eq!(status, StatusCode::NOT_FOUND);
            assert!(SystemTime::now() < end, "no scan made the cover again");
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }
    until(&app, "select count(*) = 2 from job where kind = 'scan' and state = 'done'").await;

    let givre = home.id("Le Givre").await;
    let books = [("Anne Durand/Le Phare", phare), ("Le Givre", givre), ("Les Dunes", dunes)];
    assert_eq!(home.books().await, books.map(|(path, id)| (path.to_owned(), id)));
    let places = [("Anne Durand/Le Phare", 700), ("La Mer", 300)];
    assert_eq!(home.positions().await, places.map(|(path, at)| (path.to_owned(), at)));
    assert!(home.book(mer).await["missing_at"].is_number());
    let after = [home.book(phare).await["cover"].clone(), home.book(dunes).await["cover"].clone()];
    assert_eq!(after, covers);
}

/// Enough to stop a scan in the middle.
const MANY: usize = 200;
const STOPPED: &str = "select state = 'queued' and attempts = 0
     and (select count(*) between 6 and 199 from item) from job where kind = 'scan'";

/// A first scan may last for hours: a restore does not wait for its end.
#[tokio::test]
async fn a_restore_stops_a_scan_that_starts_again_after_it() {
    let home = Home::new().await;
    for number in 0..MANY {
        home.add(&format!("{number}/1.mp3"), PLAIN);
    }
    settle(&home.root);
    let app = home.server.app.clone();
    let (_, backup) = home.admin(Method::POST, "/backups", Value::Null).await;
    scan::start(&app, None).await;
    jobs::start(&app);
    until(&app, "select count(*) > 5 from item").await;

    let uri = format!("/backups/{}/restore", backup["name"].as_str().unwrap());
    let (status, answer) = home.admin(Method::POST, &uri, Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let saved = answer["saved_as"].as_str().unwrap();
    assert!(tells(&home.server.dir.path().join("backups").join(saved), STOPPED));

    until(&app, DONE).await;
    assert_eq!(home.books().await.len(), MANY);
}

/// What a database says, from outside.
fn tells(database: &Path, sql: &str) -> bool {
    let connection = Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_ONLY);
    connection.and_then(|c| c.query_row(sql, [], |row| row.get(0))).unwrap_or(false)
}

/// The program itself. It never outlives its test.
struct Program(Child);

impl Program {
    fn start(data: &Path, books: &Path) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_chapiton"));
        command.env("CHAPITON_DATA", data).env("CHAPITON_BOOKS", books);
        command.env("CHAPITON_LISTEN", "127.0.0.1:0").stdout(Stdio::piped());
        Self(command.spawn().unwrap())
    }

    /// As the system does it. Gives what the program said.
    fn stop(mut self) -> String {
        let pid = self.0.id().to_string();
        assert!(Command::new("kill").args(["-TERM", &pid]).status().unwrap().success());
        let (status, mut said) = (self.0.wait().unwrap(), String::new());
        self.0.stdout.take().unwrap().read_to_string(&mut said).unwrap();
        assert_eq!(status.code(), Some(0), "{said}");
        said
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn the_real_server_stops_in_the_middle_of_a_scan_and_goes_on_later() {
    let dir = TempDir::new().unwrap();
    let (data, books) = (dir.path().join("data"), dir.path().join("books"));
    for number in 0..MANY {
        fs::create_dir_all(books.join(number.to_string())).unwrap();
        fs::write(books.join(format!("{number}/1.mp3")), PLAIN).unwrap();
    }
    settle(&books);
    let database = data.join("chapiton.db");
    let until = |sql| {
        let end = SystemTime::now() + Duration::from_secs(10);
        while !tells(&database, sql) {
            assert!(SystemTime::now() < end, "never: {sql}");
            std::thread::sleep(Duration::from_millis(1));
        }
    };

    let program = Program::start(&data, &books);
    until("select count(*) > 5 from item");
    let said = program.stop();
    assert!(!said.contains("WARN") && !said.contains("ERROR"), "{said}");
    assert!(tells(&database, STOPPED));
    let connection = Connection::open(&database).unwrap();
    let mut known = connection.prepare("select path from item").unwrap();
    for path in known.query_map([], |row| row.get::<_, String>(0)).unwrap() {
        poison(&books.join(path.unwrap()).join("1.mp3"));
    }

    let program = Program::start(&data, &books);
    until(DONE);
    program.stop();
    // What was found before the stop was not opened again.
    let is_whole = "select count(*) = 200 and (select value like '%\"problems\":[]%' from setting
                        where key like 'scan.%') from item where missing_at is null";
    assert!(tells(&database, is_whole));
}
