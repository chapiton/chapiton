//! What a downloaded folder becomes, and what never happens to it nor to the
//! library. The sounds are hours of silence in a few kB.
#![allow(clippy::unwrap_used)]

mod common;

use std::{
    collections::BTreeMap,
    fs::{self, File},
    os::unix::fs::{MetadataExt, PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, SystemTime},
};

use axum::http::{Method, StatusCode};
use chapiton::{
    Error,
    jobs::{self, Stop, Task},
    metadata::{self, Metadata, Volume},
    requests::{
        Wanted,
        shelve::{
            self,
            Shelved::{self, Doubtful, Refused},
            Trust, shelve,
        },
    },
    scan,
};
use common::{LISTENER, Server};
use serde_json::{Value, json};
use tempfile::TempDir;

const PLAIN: &[u8] = include_bytes!("fixtures/plain.mp3");
const VBR: &[u8] = include_bytes!("fixtures/vbr.mp3");
const M4B: &[u8] = include_bytes!("fixtures/chapters.m4b");
const FLAC: &[u8] = include_bytes!("fixtures/silence.flac");
const FRAGMENTS: &[u8] = include_bytes!("fixtures/fragments.m4b");
const OPUS: &[u8] = include_bytes!("fixtures/silence.opus");
const HOUR: usize = 3600;
const IDENTITY: &str = ".chapiton-library";
const NUMBERS: &str = "select count(*) from setting where key like 'folder.%'";
const EMPTY: &str = "folder_empty";
const UNKNOWN: &str = "folder_unknown";

/// A server with one library, and a folder where books are downloaded.
struct Home {
    server: Server,
    library: PathBuf,
    downloads: PathBuf,
    id: i64,
    _dir: TempDir,
}

/// What a file is on the disk, except how many names it has.
#[derive(Debug, PartialEq)]
struct State {
    content: Vec<u8>,
    date: SystemTime,
    mode: u32,
}

impl Home {
    async fn new() -> Self {
        let (server, dir) = (Server::start().await, TempDir::new().unwrap());
        let [library, downloads] = ["books", "downloads"].map(|name| dir.path().join(name));
        fs::create_dir(&library).unwrap();
        fs::create_dir(&downloads).unwrap();
        let body = json!({ "name": "Livres", "folders": [library] });
        let answer = server.call(&server.admin, Method::POST, "/api/v1/libraries", Some(body));
        let (status, answer) = answer.await;
        assert_eq!(status, StatusCode::CREATED, "{answer}");
        let id = answer["id"].as_i64().unwrap();
        Self { server, library, downloads, id, _dir: dir }
    }

    fn download(&self, path: &str, content: impl AsRef<[u8]>) {
        add(&self.downloads.join(path), content);
    }

    /// `source` is relative to the folder of the downloads.
    async fn try_shelve(&self, source: &str, book: &Wanted) -> chapiton::Result<Shelved> {
        self.shelve_from(&self.downloads.join(source), book, Trust::Nobody, Stop::default()).await
    }

    async fn shelve_from(
        &self,
        source: &Path,
        book: &Wanted,
        trust: Trust,
        stop: Stop,
    ) -> chapiton::Result<Shelved> {
        let task = Task { id: 0, key: "1".to_owned(), payload: Value::Null, stop };
        let folder = self.count("select id from library_folder").await;
        shelve(&self.server.app, &task, source, book, folder, trust).await
    }

    /// A person said that it is the book.
    async fn trust(&self, source: &str, book: &Wanted) -> Shelved {
        let source = self.downloads.join(source);
        self.shelve_from(&source, book, Trust::Person, Stop::default()).await.unwrap()
    }

    async fn shelve(&self, source: &str, book: &Wanted) -> i64 {
        match self.try_shelve(source, book).await.unwrap() {
            Shelved::Done(item) => item,
            answer => panic!("{source}: {answer:?}"),
        }
    }

    /// What is in the library, by path, without the file by which it is recognised.
    fn books(&self) -> BTreeMap<String, State> {
        let mut books = states(&self.library);
        books.remove(IDENTITY);
        books
    }

    fn names(&self) -> Vec<String> {
        self.books().into_keys().collect()
    }

    async fn count(&self, sql: &'static str) -> i64 {
        self.server.app.db.read(move |c| Ok(c.query_row(sql, [], |row| row.get(0))?)).await.unwrap()
    }

    async fn write(&self, sql: &'static str) {
        self.server.app.db.write(move |t| Ok(t.execute(sql, [])?)).await.unwrap();
    }

    /// What the last scan says of the folder, and how many books are missing.
    async fn state(&self) -> (Vec<String>, i64) {
        let uri = format!("/api/v1/libraries/{}/scan", self.id);
        let (_, outcome) = self.server.call(&self.server.admin, Method::GET, &uri, None).await;
        let problems = outcome["problems"].as_array().unwrap().iter();
        let problems = problems.filter(|problem| problem["path"] == json!(self.library));
        let reasons = problems.map(|problem| problem["reason"].as_str().unwrap().to_owned());
        let missing = self.count("select count(*) from item where missing_at is not null").await;
        (reasons.collect(), missing)
    }

    async fn accept(&self, folder: &Path) -> StatusCode {
        self.try_accept(folder).await.0
    }

    async fn try_accept(&self, folder: &Path) -> (StatusCode, Value) {
        let uri = format!("/api/v1/libraries/{}/accept", self.id);
        let body = Some(json!({ "folder": folder }));
        self.server.call(&self.server.admin, Method::POST, &uri, body).await
    }

    /// As if Chapiton never wrote there.
    async fn forget(&self) {
        fs::remove_file(self.library.join(IDENTITY)).unwrap();
        self.write("delete from setting where key like 'folder.%'").await;
    }

    async fn has_cover(&self, item: i64) -> bool {
        let sql = "select cover <> 0 from item where id = ?1";
        let read =
            self.server.app.db.read(move |c| Ok(c.query_row(sql, [item], |row| row.get(0))?));
        read.await.unwrap()
    }

    async fn metadata(&self, item: i64) -> Metadata {
        self.server.app.db.read(move |c| metadata::read(c, item)).await.unwrap()
    }

    /// The paths of the files of a book, in the order of listening.
    async fn tracks(&self, item: i64) -> Vec<String> {
        let read = self.server.app.db.read(move |c| {
            let mut statement =
                c.prepare("select path from file where item_id = ?1 order by position")?;
            let rows = statement.query_map([item], |row| row.get(0))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        });
        read.await.unwrap()
    }

    /// A scan of all the library, a day later.
    async fn scan(&self) {
        settle(&self.library);
        let taken = self.server.app.db.write(|t| {
            t.execute("delete from job", [])?;
            jobs::plan(t)
        });
        taken.await.unwrap();
        let (key, stop) = (self.id.to_string(), Stop::default());
        let task = Task { id: 0, key, payload: Value::Null, stop };
        (scan::LIBRARY.run)(self.server.app.clone(), task).await.unwrap();
    }
}

fn add(path: &Path, content: impl AsRef<[u8]>) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

/// Each file, and each folder that has nothing in it.
fn states(folder: &Path) -> BTreeMap<String, State> {
    let mut states = BTreeMap::new();
    let mut folders = vec![folder.to_owned()];
    while let Some(next) = folders.pop() {
        let entries: Vec<_> = fs::read_dir(&next).unwrap().map(Result::unwrap).collect();
        let mut add = |path: &Path, is_folder: bool| {
            let metadata = fs::symlink_metadata(path).unwrap();
            let content = if metadata.is_file() { fs::read(path).unwrap() } else { Vec::new() };
            let name = path.strip_prefix(folder).unwrap().to_str().unwrap().to_owned();
            let name = if is_folder { name + "/" } else { name };
            let (date, mode) = (metadata.modified().unwrap(), metadata.mode());
            states.insert(name, State { content, date, mode });
        };
        if entries.is_empty() && next != folder {
            add(&next, true);
        }
        for entry in entries {
            if entry.file_type().unwrap().is_dir() {
                folders.push(entry.path());
            } else {
                add(&entry.path(), false);
            }
        }
    }
    states
}

fn settle(folder: &Path) {
    for path in fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().path()) {
        if path.is_dir() {
            settle(&path);
        } else {
            make_older(&path);
        }
    }
    make_older(folder);
}

/// Of a day, only once.
fn make_older(path: &Path) {
    let date = fs::metadata(path).unwrap().modified().unwrap();
    if date.elapsed().is_ok_and(|age| age < Duration::from_secs(HOUR as u64)) {
        let date = date - Duration::from_secs(24 * HOUR as u64);
        File::open(path).unwrap().set_modified(date).unwrap();
    }
}

fn mp3(tags: &[(&str, &str)]) -> Vec<u8> {
    [id3(tags), PLAIN.to_vec()].concat()
}

fn id3(tags: &[(&str, &str)]) -> Vec<u8> {
    let size = |size: usize| [21, 14, 7, 0].map(|shift| (size >> shift & 127) as u8);
    let frame = |(name, value): &(&str, &str)| {
        [name.as_bytes(), &size(value.len() + 1), &[0, 0, 3], value.as_bytes()].concat()
    };
    let frames: Vec<u8> = tags.iter().flat_map(frame).collect();
    [b"ID3\x04\0\0", &size(frames.len())[..], &frames].concat()
}

/// One byte lasts a second.
fn wav(seconds: usize, tags: &[(&str, &str)]) -> Vec<u8> {
    let chunk = |name: &[u8], content: &[u8]| {
        let end = vec![0; content.len() % 2];
        [name, &(content.len() as u32).to_le_bytes(), content, &end].concat()
    };
    let content = [
        b"WAVE",
        &chunk(b"fmt ", b"\x01\0\x01\0\x01\0\0\0\x01\0\0\0\x01\0\x08\0")[..],
        &chunk(b"data", &vec![0x80; seconds]),
        &chunk(b"id3 ", &id3(tags)),
    ];
    chunk(b"RIFF", &content.concat())
}

fn album(name: &str) -> [(&str, &str); 1] {
    [("TALB", name)]
}

fn picture(width: u16) -> Vec<u8> {
    let mut jpeg = Vec::new();
    let pixels = [200, 40, 30].repeat(usize::from(width) * 20);
    let encoder = jpeg_encoder::Encoder::new(&mut jpeg, 80);
    encoder.encode(&pixels, width, 20, jpeg_encoder::ColorType::Rgb).unwrap();
    jpeg
}

fn wanted(title: &str, hours: usize) -> Wanted {
    let metadata = Metadata {
        title: title.to_owned(),
        authors: vec!["Zoé Durand".to_owned()],
        ..Metadata::default()
    };
    Wanted { metadata, duration_ms: (hours * HOUR * 1000) as i64 }
}

#[tokio::test]
async fn a_download_becomes_a_book() {
    let home = Home::new().await;
    let tags = [("TALB", "Le Phare (Unabridged)"), ("TPE1", "Zoé Durand"), ("TCON", "Podcast")];
    home.download("Le.Phare-GROUP/01 Un.wav", wav(HOUR, &tags));
    home.download("Le.Phare-GROUP/02 Deux.WAV", wav(2 * HOUR, &tags));
    home.download("Le.Phare-GROUP/Cover.jpeg", picture(30));
    home.download("Le.Phare-GROUP/back.jpg", picture(40));
    home.download("Le.Phare-GROUP/infos.nfo", "Merci");
    let before = states(&home.downloads);
    let book = Metadata {
        title: "Le Phare : tome \"un\" ?".to_owned(),
        subtitle: "Un hiver".to_owned(),
        authors: vec!["Zoé Durand".to_owned(), "Luc Martin".to_owned()],
        narrators: vec!["Anne Petit".to_owned()],
        series: vec![
            Volume { name: "Les Marées".to_owned(), number: "2.5".to_owned() },
            Volume { name: "Le Large".to_owned(), number: String::new() },
        ],
        description: "Une île.\n\nEt \"la mer\".".to_owned(),
        publisher: "Le Grand Large".to_owned(),
        year: Some(2019),
        language: "french".to_owned(),
        genres: vec!["Roman".to_owned(), "Mer, vent".to_owned()],
        asin: Some("B0TEST0001".to_owned()),
        isbn: Some("9780000000002".to_owned()),
    };
    // The tags do not say all of the title: only the catalogue is right.
    let refused = Wanted { metadata: book.clone(), duration_ms: 0 };
    let refused = home.try_shelve("Le.Phare-GROUP", &refused).await.unwrap();
    assert_eq!(refused, Doubtful("doubtful_title"));

    let book = Metadata { title: "Le Phare".to_owned(), ..book };
    let book = Wanted { metadata: book, duration_ms: 3 * HOUR as i64 * 1000 };
    let item = home.shelve("Le.Phare-GROUP", &book).await;
    assert_eq!(home.metadata(item).await, book.metadata);
    let place = "Zoé Durand/Les Marées/02.5 - Le Phare";
    let names = ["01 Un.wav", "02 Deux.wav", "cover.jpg", "metadata.json"];
    let paths = names.map(|name| format!("{place}/{name}"));
    assert_eq!(home.names(), paths);
    assert_eq!(home.tracks(item).await, paths[..2]);
    assert_eq!(home.count("select duration_ms / 1000 from item").await, 3 * HOUR as i64);
    assert_ne!(home.count("select cover from item").await, 0);

    // No byte of the sound is there twice, and nobody can change the rest through another name.
    assert_eq!(states(&home.downloads), before);
    let links = paths.map(|path| fs::metadata(home.library.join(path)).unwrap().nlink());
    assert_eq!(links, [2, 2, 1, 1]);

    // Once more, as a job that died before it could say that it had ended.
    let there = home.books();
    assert_eq!(home.shelve("Le.Phare-GROUP", &book).await, item);
    home.write("delete from item").await;
    let again = home.shelve("Le.Phare-GROUP", &book).await;
    assert_eq!(home.metadata(again).await, book.metadata);
    assert_eq!(home.books(), there);
    home.scan().await;
    assert_eq!(home.count("select id from item").await, again);
    assert_eq!(home.metadata(again).await, book.metadata);
}

#[tokio::test]
async fn a_book_may_be_one_file() {
    let home = Home::new().await;
    home.download("Le Vent.m4b", M4B);
    let mut book = wanted("Le Vent du nord", 0);
    book.metadata.authors = vec!["Anne Durand".to_owned()];
    let item = home.shelve("Le Vent.m4b", &book).await;
    assert_eq!(home.tracks(item).await, ["Anne Durand/Le Vent du nord/Le Vent.m4b"]);
    assert_ne!(home.count("select count(*) from chapter").await, 0);

    // Another edition does not replace it.
    let other = Wanted { duration_ms: 1000, ..book };
    home.download("second.flac", FLAC);
    let second = home.shelve("second.flac", &other).await;
    assert_eq!(home.tracks(second).await, ["Anne Durand/Le Vent du nord (2)/second.flac"]);
    assert_ne!(item, second);
}

#[tokio::test]
async fn what_is_not_the_book_stays_out() {
    let home = Home::new().await;
    let is = |expected: Shelved, files: &[(&str, Vec<u8>)], book: &Wanted| {
        let folder = format!("{:03}", fs::read_dir(&home.downloads).unwrap().count());
        fs::create_dir(home.downloads.join(&folder)).unwrap();
        for (name, content) in files {
            home.download(&format!("{folder}/{name}"), content);
        }
        let (home, book) = (&home, book.clone());
        async move {
            let answer = home.try_shelve(&folder, &book).await.unwrap();
            assert_eq!(answer, expected, "{folder}");
            assert_eq!(home.names(), [""; 0], "{folder}");
        }
    };
    let phare = wanted("Le Phare", 3);
    let unknown = wanted("Le Phare", 0);
    let good = || wav(3 * HOUR, &album("Le Phare"));

    is(Refused("no_audio"), &[], &phare).await;
    let others = [("a.zip", good()), ("a.exe", good()), (".a.wav", good()), ("a.txt", good())];
    is(Refused("no_audio"), &others, &phare).await;
    is(Refused("no_audio"), &[("@eaDir/a.wav", good())], &phare).await;
    is(Refused("format_not_supported"), &[("a.aax", good()), ("b.txt", Vec::new())], &phare).await;

    let cut = |content: &[u8], length: usize| content[..length].to_vec();
    is(Refused("broken_file"), &[("a.wav", Vec::new())], &phare).await;
    is(Refused("broken_file"), &[("a.wav", b"MZ is a program".to_vec())], &phare).await;
    is(Refused("broken_file"), &[("1.wav", wav(HOUR, &[])), ("2.mp3", vec![0; 9000])], &phare)
        .await;
    is(Refused("broken_file"), &[("1.wav", cut(&good(), 3 * HOUR - 10))], &phare).await;
    for (name, content) in [("a.m4b", M4B), ("a.flac", FLAC), ("a.opus", OPUS), ("a.mp3", VBR)] {
        let content = cut(content, content.len() / 4);
        is(Refused("broken_file"), &[(name, content)], &unknown).await;
    }

    is(Doubtful("too_short"), &[("a.wav", wav(HOUR, &[]))], &phare).await;
    is(Doubtful("too_short"), &[("a.wav", wav(HOUR, &album("Le Phare")))], &phare).await;
    is(Doubtful("too_long"), &[("a.wav", wav(5 * HOUR, &album("Le Phare")))], &phare).await;
    is(
        Doubtful("too_long"),
        &[("1.wav", good()), ("2.wav", wav(HOUR, &album("Le Phare")))],
        &phare,
    )
    .await;

    // The numbers of the files tell that one was not downloaded.
    let hour = |track| wav(HOUR, &[("TALB", "Le Phare"), ("TRCK", track)]);
    for (expected, names) in [
        (Refused("too_short"), ["01 Un.wav", "03 Trois.wav"]),
        (Refused("too_short"), ["Phare - 02.wav", "Phare - 03.wav"]),
        (Refused("too_short"), ["CD1/1.wav", "CD3/1.wav"]),
        (Doubtful("too_short"), ["01 Un.wav", "02 Deux.wav"]),
        (Doubtful("too_short"), ["CD1/1.wav", "CD2/2.wav"]),
        (Doubtful("too_short"), ["Un.wav", "Trois.wav"]),
        (Doubtful("too_short"), ["1984 a.wav", "1984 b.wav"]),
    ] {
        let file = |name| (name, wav(HOUR, &album("Le Phare")));
        is(expected, &names.map(file), &phare).await;
    }
    is(Refused("too_short"), &[("a.wav", hour("1")), ("b.wav", hour("3/3"))], &phare).await;
    is(Doubtful("too_short"), &[("a.wav", hour("1")), ("b.wav", hour("2"))], &phare).await;

    // One file is as long as the book, but what is beside it may be its end.
    is(Doubtful("too_long"), &[("Le Phare.wav", good()), ("2.wav", wav(HOUR, &[]))], &phare).await;
    is(
        Doubtful("too_long"),
        &[("1.wav", good()), ("Fin/1.wav", wav(HOUR, &album("Le Phare")))],
        &phare,
    )
    .await;
    let untagged = [("Le Phare/1.wav", wav(3 * HOUR, &[])), ("Le Phare/Fin.wav", wav(HOUR, &[]))];
    is(Doubtful("too_long"), &untagged, &phare).await;

    // As long as the book that was asked for, and with the right name outside.
    let saga = Wanted {
        metadata: Metadata {
            series: vec![Volume { name: "Les Marées".to_owned(), number: "1".to_owned() }],
            ..phare.metadata.clone()
        },
        ..phare.clone()
    };
    for (expected, title) in [
        (Doubtful("other_title"), "Le Phare 2"),
        (Doubtful("doubtful_title"), "Le Phare (1/2)"),
        (Doubtful("other_title"), "Le Phare, Book Two"),
        (Doubtful("doubtful_title"), "Les Marées, tome 1"),
        (Refused("other_title"), "Les Marées, tome 2"),
        (Doubtful("other_title"), "La Pluie"),
    ] {
        is(expected, &[("Le Phare.wav", wav(3 * HOUR, &album(title)))], &saga).await;
        let title = [("TIT2", title)];
        is(expected, &[("Le Phare.wav", wav(3 * HOUR, &title))], &saga).await;
    }
    let luc = [("TALB", "Le Phare"), ("TPE1", "Luc Martin")];
    is(Doubtful("other_author"), &[("a.wav", wav(3 * HOUR, &luc))], &phare).await;
    let doubtful = [("1.wav", wav(HOUR, &album("Le Phare 2"))), ("3.wav", wav(HOUR, &[]))];
    is(Refused("too_short"), &doubtful, &phare).await;

    // It may be one of these files, that is not as long as it should be.
    let pack = [("a.wav", wav(HOUR, &album("Le Phare"))), ("b.wav", wav(HOUR, &album("La Pluie")))];
    is(Doubtful("several_books"), &pack, &phare).await;
    is(Doubtful("several_books"), &pack, &unknown).await;
    let pack =
        [("a.wav", wav(HOUR, &album("Le Phare 2"))), ("b.wav", wav(HOUR, &album("La Pluie")))];
    is(Doubtful("several_books"), &pack, &phare).await;
    let zoe = [("TALB", "Le Phare"), ("TPE1", "Zoé Durand")];
    let luc = [("TALB", "Le Phare"), ("TPE1", "Luc Martin")];
    let people = [("a.wav", wav(HOUR, &zoe)), ("b.wav", wav(HOUR, &luc))];
    is(Doubtful("several_books"), &people, &phare).await;

    // Two books may be as long as this one.
    for (expected, title) in [
        (Doubtful("several_books"), "Le Phare et la Mer"),
        (Doubtful("doubtful_title"), "Le Phare : la Mer"),
        (Doubtful("doubtful_title"), "Le Phare (Abridged)"),
    ] {
        let files =
            [("a.wav", title), ("b.wav", title), ("c.wav", "Le Phare"), ("d.wav", "Le Phare")];
        let files = files.map(|(name, title)| (name, wav(HOUR * 3 / 4, &album(title))));
        is(expected, &files, &phare).await;
    }

    // These numbers may be those of its chapters.
    let chapters =
        [("1.wav", "Les Marées 1"), ("2.wav", "Les Marées 2"), ("3.wav", "Les Marées 3")];
    let chapters = chapters.map(|(name, title)| (name, wav(HOUR, &album(title))));
    is(Doubtful("several_books"), &chapters, &saga).await;

    // Twice the same one, and a book beside its parts.
    let two = [("a/a.wav", good()), ("b/b.wav", good())];
    is(Doubtful("several_books"), &two, &phare).await;
    let [one, other] = two;
    is(Refused("broken_file"), &[one, other, ("c.wav", Vec::new())], &phare).await;
    let formats = [("a.wav", good()), ("b.mp3", mp3(&album("Le Phare")))];
    is(Doubtful("several_books"), &formats, &unknown).await;
    // A scan would make two books of them.
    let albums = [
        ("a.wav", wav(HOUR, &album("Le Phare"))),
        ("b.wav", wav(2 * HOUR, &album("Le Phare: Le Phare"))),
    ];
    let named_after = Wanted {
        metadata: Metadata { subtitle: "Le Phare".to_owned(), ..phare.metadata.clone() },
        ..phare.clone()
    };
    is(Doubtful("several_books"), &albums, &named_after).await;

    is(Doubtful("unknown_book"), &[("a.wav", wav(3 * HOUR, &[]))], &unknown).await;
    assert_eq!(home.count("select count(*) from item").await, 0);
}

/// The name of the release was accepted before it was downloaded, and one sign alone never refuses.
#[tokio::test]
async fn what_the_tags_and_the_duration_say_together() {
    const ADA: &str = "Ada Fields";
    const ROAD: &str = "The Salt Road: A Novel";
    const DONE: Shelved = Shelved::Done(0);
    const LONG: Shelved = Doubtful("too_long");
    const DOUBT: Shelved = Doubtful("doubtful_title");
    const TITLE: Shelved = Doubtful("other_title");
    const REFUSED: Shelved = Refused("other_title");
    const AUTHOR: Shelved = Doubtful("other_author");
    const NOTHING: Shelved = Doubtful("unknown_book");
    let home = Home::new().await;
    let table = [
        // The book, what its tags say, and the answer if the duration is right, wrong, not known.
        (ROAD, "The Salt Road: A Novel", ADA, [DONE, LONG, DONE]),
        (ROAD, "The Salt Road", ADA, [DONE, LONG, DONE]),
        (ROAD, "Salt and Sand, Book 1: The Salt Road (Unabridged)", ADA, [DONE, LONG, DONE]),
        (ROAD, "The Salt Road [English] - read by Luc Martin", ADA, [DONE, LONG, DONE]),
        ("Tides", "Tides lu par Luc Martin", ADA, [DONE, LONG, DONE]),
        // A part of the title, or a note that only the duration can explain.
        ("Tides: Low Water", "Tides", ADA, [DONE, LONG, DOUBT]),
        ("Tides (Low Water)", "Tides", ADA, [DONE, LONG, DOUBT]),
        ("Tides [Low Water]", "Tides (Unabridged)", ADA, [DONE, LONG, DOUBT]),
        (ROAD, "The Salt Road (Abridged)", ADA, [DONE, LONG, DOUBT]),
        // Nothing.
        (ROAD, "", "", [DONE, LONG, NOTHING]),
        (ROAD, "Audiobook", ADA, [DONE, LONG, NOTHING]),
        (ROAD, "CD 1", ADA, [DONE, LONG, NOTHING]),
        // The same start, and an end that is not the one of the book.
        ("Tides: Low Water", "Tides: High Wind", ADA, [DOUBT, DOUBT, DOUBT]),
        ("Tides", "Tides: The Second Tides", ADA, [DOUBT, DOUBT, DOUBT]),
        // Another language: a translation is often as long.
        (ROAD, "The Salt Road [French]", ADA, [DOUBT, DOUBT, DOUBT]),
        (ROAD, "The Salt Road: A Novel (English, French)", ADA, [DOUBT, DOUBT, DOUBT]),
        ("Tides: Low Water", "Tides [French]", ADA, [DOUBT, DOUBT, DOUBT]),
        (ROAD, "Audiobook [French]", ADA, [DOUBT, DOUBT, DOUBT]),
        // A part, all the volumes, or only the series.
        (ROAD, "The Salt Road: A Novel (Part 2)", ADA, [DOUBT, DOUBT, DOUBT]),
        (ROAD, "The Salt Road (2/2)", ADA, [DOUBT, DOUBT, DOUBT]),
        (ROAD, "The Salt Road, the complete trilogy", ADA, [DOUBT, DOUBT, DOUBT]),
        (ROAD, "Book 2", ADA, [DOUBT, DOUBT, DOUBT]),
        (ROAD, "Salt and Sand", ADA, [DOUBT, DOUBT, DOUBT]),
        (ROAD, "Salt and Sand (2021)", ADA, [DOUBT, DOUBT, DOUBT]),
        // Clearly another volume of the series.
        (ROAD, "Salt and Sand, Book 2", ADA, [REFUSED, REFUSED, TITLE]),
        (ROAD, "Salt and Sand T02 - The Dry Well", ADA, [REFUSED, REFUSED, TITLE]),
        // The same with the title: another publisher may count the volumes in another way.
        (ROAD, "The Salt Road 2", ADA, [TITLE, REFUSED, TITLE]),
        (ROAD, "The Salt Road, Book Two", ADA, [TITLE, REFUSED, TITLE]),
        (ROAD, "Salt and Sand, Book 2: The Salt Road", ADA, [TITLE, REFUSED, TITLE]),
        // A longer title is the one of another book, or has a word that nobody knows.
        ("Tides", "Tides and Winds", ADA, [TITLE, REFUSED, TITLE]),
        ("Tides", "Children of Tides", ADA, [TITLE, REFUSED, TITLE]),
        // Another title: it may be a translation, or not be a title.
        (ROAD, "La Route du sel", ADA, [TITLE, REFUSED, TITLE]),
        (ROAD, "The Dry Well", ADA, [TITLE, REFUSED, TITLE]),
        // Another author: it may be another alphabet.
        (ROAD, "The Salt Road: A Novel", "Ада Филдс", [AUTHOR, Refused("other_author"), AUTHOR]),
        (ROAD, "Salt and Sand", "Luc Martin", [AUTHOR, Refused("other_author"), AUTHOR]),
        (ROAD, "", "Luc Martin", [AUTHOR, Refused("other_author"), AUTHOR]),
        (ROAD, "La Route du sel", "Luc Martin", [TITLE, REFUSED, TITLE]),
    ];
    for (index, (title, tag, author, answers)) in table.into_iter().enumerate() {
        for name in ["TALB", "TIT2"] {
            let source = format!("{index} {name}.wav");
            home.download(&source, wav(3 * HOUR, &[(name, tag), ("TPE1", author)]));
            for (hours, expected) in [3, 1, 0].into_iter().zip(answers) {
                let mut book = wanted(title, hours);
                // Each line has a folder of its own.
                book.metadata.authors = vec!["o".repeat(index + 1), ADA.to_owned()];
                book.metadata.language = "English".to_owned();
                book.metadata.series =
                    vec![Volume { name: "Salt and Sand".to_owned(), number: "1".to_owned() }];
                let answer = match home.try_shelve(&source, &book).await.unwrap() {
                    Shelved::Done(_) => DONE,
                    answer => answer,
                };
                assert_eq!(answer, expected, "{title:?} as {tag:?} by {author:?}, {hours} hours");
            }
        }
    }
    // The number of the shop is the one of this very recording, whatever the names are.
    let tags = [("TXXX", "ASIN\0B0TEST0001"), ("TALB", "La Route du sel"), ("TPE1", "Luc Martin")];
    home.download("asin.wav", wav(3 * HOUR, &tags));
    let mut book = wanted(ROAD, 0);
    book.metadata.asin = Some("B0TEST0001".to_owned());
    home.shelve("asin.wav", &book).await;
}

/// These files are whole, but what their start says of their length is nothing, or is not true.
#[tokio::test]
async fn a_file_does_not_always_say_how_long_it_is() {
    let home = Home::new().await;
    // Where the frames start in this file, and after the eighth of the sixteen that it has.
    let (start, middle) = (8256, 8256 + 8 * 11);
    let mut piped = FLAC.to_vec();
    piped[21..26].fill(0);
    let unknown = |length: u32| {
        let mut wav = wav(HOUR, &[]);
        let place = wav.windows(4).position(|name| name == b"data").unwrap() + 4;
        wav[place..place + 4].copy_from_slice(&length.to_le_bytes());
        // Nothing can follow a sound without an end.
        wav.truncate(place + 4 + HOUR);
        wav
    };
    let mut wrong = Vec::new();
    for (index, (files, duration_ms)) in [
        (vec![("a.m4b", FRAGMENTS.to_vec())], 3128),
        (vec![("a.flac", piped)], 1000),
        (vec![("a.wav", unknown(0))], HOUR * 1000),
        (vec![("a.wav", unknown(u32::MAX))], HOUR * 1000),
        (vec![("a.flac", [FLAC, &[0; 200_000]].concat())], 1000),
        (
            vec![
                ("1.flac", FLAC[..middle].to_vec()),
                ("2.flac", [&FLAC[..start], &FLAC[middle..]].concat()),
            ],
            1000,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        for (name, content) in &files {
            home.download(&format!("{index}/{name}"), content);
        }
        let mut book = wanted("Le Phare", 0);
        book.metadata.authors = vec!["o".repeat(index + 1)];
        let answer = home.trust(&index.to_string(), &book).await;
        let last = "select coalesce((select duration_ms from item order by id desc), 0)";
        let last = home.count(last).await;
        if !matches!(answer, Shelved::Done(_)) || last != duration_ms as i64 {
            wrong.push((index, answer, last));
        }
    }
    assert!(wrong.is_empty(), "{wrong:?}");
}

#[tokio::test]
async fn a_folder_with_too_many_files_is_no_book() {
    let home = Home::new().await;
    home.download("a/book.wav", wav(3 * HOUR, &album("Le Phare")));
    for count in 1..10_000 {
        File::create(home.downloads.join(format!("a/{count}.txt"))).unwrap();
    }
    let book = wanted("Le Phare", 3);
    home.shelve("a", &book).await;
    home.download("a/one more.txt", "");
    assert_eq!(home.try_shelve("a", &book).await.unwrap(), Refused("several_books"));
    // A person cannot look at them either.
    assert_eq!(home.trust("a", &book).await, Refused("several_books"));
}

#[tokio::test]
async fn a_person_decides_what_is_doubtful() {
    let home = Home::new().await;
    // One second more for each: their sizes say which one is where.
    let long = |more: usize, title| wav(3 * HOUR + more, &album(title));
    let luc = wav(3 * HOUR, &[("TPE1", "Luc Martin")]);
    for (index, (answer, files, hours)) in [
        (Doubtful("doubtful_title"), vec![("a.wav", long(0, "Le Phare 2"))], 3),
        (Doubtful("too_short"), vec![("a.wav", long(0, "Le Phare"))], 5),
        (Doubtful("too_long"), vec![("a.wav", long(0, "Le Phare"))], 1),
        (Doubtful("unknown_book"), vec![("a.wav", long(0, ""))], 0),
        // All of them, in their order.
        (
            Doubtful("several_books"),
            vec![
                ("A/3.wav", long(2, "Le Phare")),
                ("B/2.wav", long(1, "Le Phare")),
                ("B/10.wav", long(0, "La Pluie")),
            ],
            3,
        ),
        (Refused("other_title"), vec![("a.wav", long(0, "La Pluie"))], 1),
        (Refused("other_author"), vec![("a.wav", luc)], 1),
        (
            Refused("too_short"),
            vec![("1.wav", long(1, "Le Phare")), ("3.wav", long(0, "Le Phare"))],
            9,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let source = index.to_string();
        for (name, content) in &files {
            home.download(&format!("{source}/{name}"), content);
        }
        let before = states(&home.downloads);
        let mut book = wanted("Le Phare", hours);
        // Each one has a place of its own.
        book.metadata.authors = vec![format!("Author {index}")];
        assert_eq!(home.try_shelve(&source, &book).await.unwrap(), answer, "{source}");
        let Shelved::Done(item) = home.trust(&source, &book).await else { panic!("{source}") };
        assert_eq!(home.metadata(item).await, book.metadata);
        let tracks = home.tracks(item).await;
        let found = tracks.iter().map(|path| fs::read(home.library.join(path)).unwrap());
        assert!(found.eq(files.into_iter().map(|(_, content)| content)), "{source}: {tracks:?}");
        assert_eq!(states(&home.downloads), before);
    }

    // No word of a person makes a file whole.
    let books = home.names();
    let good = || long(0, "Le Phare");
    for (index, (code, files)) in [
        ("no_audio", vec![("a.txt", good())]),
        ("format_not_supported", vec![("a.aax", good())]),
        ("broken_file", vec![("a.wav", good()[..HOUR].to_vec())]),
        ("broken_file", vec![("a/a.wav", good()), ("b/b.wav", good()), ("c.wav", Vec::new())]),
    ]
    .into_iter()
    .enumerate()
    {
        for (name, content) in files {
            home.download(&format!("bad {index}/{name}"), content);
        }
        let answer = home.trust(&format!("bad {index}"), &wanted("Le Phare", 3)).await;
        assert_eq!(answer, Refused(code));
    }
    assert_eq!(home.names(), books);
}

#[tokio::test]
async fn what_a_cut_run_left_can_be_cleaned() {
    let home = Home::new().await;
    let (book, other) = (wanted("Le Phare", 3), wanted("La Pluie", 3));
    let app = &home.server.app;
    let folder = home.count("select id from library_folder").await;

    // There is nothing.
    shelve::clean(app, &book, folder).await.unwrap();
    assert_eq!(home.names(), [""; 0]);

    // The one of this book, and nothing else that is there. Its name is always the same.
    home.download("a.wav", wav(3 * HOUR, &[]));
    home.shelve("a.wav", &book).await;
    home.shelve("a.wav", &other).await;
    let there = home.books();
    let left = |name: &str| home.library.join(format!("Zoé Durand/.chapiton-{name}"));
    let [mine, not_mine] = ["530de6214be0ef09", "0000000000000000"].map(left);
    for folder in [&mine, &not_mine] {
        add(&folder.join("a.wav"), "x");
        add(&folder.join("more/b.wav"), "x");
    }
    shelve::clean(app, &book, folder).await.unwrap();
    assert!(!mine.exists() && not_mine.join("more/b.wav").exists());
    fs::remove_dir_all(&not_mine).unwrap();
    assert_eq!(home.books(), there);

    // A link leaves, but what it leads to stays.
    let elsewhere = home.downloads.join("elsewhere");
    add(&elsewhere.join("a.wav"), "x");
    symlink(&elsewhere, &mine).unwrap();
    shelve::clean(app, &book, folder).await.unwrap();
    assert!(elsewhere.join("a.wav").exists() && fs::symlink_metadata(&mine).is_err());
    // Neither does it go through the folder of the author.
    let author = home.library.join("Zoé Durand");
    let away = home.downloads.join("away");
    add(&mine.join("a.wav"), "x");
    fs::rename(&author, &away).unwrap();
    symlink(&away, &author).unwrap();
    shelve::clean(app, &book, folder).await.unwrap();
    assert!(mine.join("a.wav").exists());

    // The disk of the library left, then its row.
    let away = home.library.with_extension("away");
    fs::rename(&home.library, &away).unwrap();
    shelve::clean(app, &book, folder).await.unwrap();
    assert!(!home.library.exists());
    fs::create_dir(&home.library).unwrap();
    shelve::clean(app, &book, folder).await.unwrap();
    assert_eq!(home.names(), [""; 0]);
    fs::remove_dir(&home.library).unwrap();
    fs::rename(&away, &home.library).unwrap();
    home.write("delete from library_folder").await;
    shelve::clean(app, &book, folder).await.unwrap();
    assert!(mine.join("a.wav").exists());
}

#[tokio::test]
async fn durations_may_differ_a_little() {
    let home = Home::new().await;
    for (minutes, wanted_minutes, code) in [
        (600, 600, ""),
        (583, 600, ""),
        (581, 600, "too_short"),
        (629, 600, ""),
        (631, 600, "too_long"),
        // Of a short story, the catalogue only knows the minutes.
        (9, 10, ""),
        (8, 10, "too_short"),
        (11, 10, ""),
        (12, 10, "too_long"),
    ] {
        let title = format!("Le Phare {minutes}");
        home.download(&format!("{title}.wav"), wav(minutes * 60, &album(&title)));
        let duration_ms = wanted_minutes * 60 * 1000;
        let book = Wanted { duration_ms, ..wanted(&title, 0) };
        let answer = home.try_shelve(&format!("{title}.wav"), &book).await.unwrap();
        match answer {
            Shelved::Done(_) => assert_eq!(code, "", "{title}"),
            Doubtful(found) | Refused(found) => assert_eq!(found, code, "{title}"),
        }
    }
}

#[tokio::test]
async fn the_right_book_of_several() {
    let home = Home::new().await;
    let pairs = [
        ("Le Phare (Tome I)", "Le Phare (Tome II)"),
        ("Le Phare (Partie 1)", "Le Phare (Partie 2)"),
        ("Le Phare (1 of 5)", "Le Phare (2 of 5)"),
        ("Le Phare", "L'Enfant du Phare"),
        ("Le Phare", "Le Phare et la Mer"),
    ];
    // Of the same length, so that only the names count. Each in its folder, then all together.
    for (index, (one, two)) in pairs.into_iter().enumerate() {
        for (folder, title) in [("A", one), ("B", two)] {
            let content = wav(3 * HOUR, &album(title));
            home.download(&format!("{index}/{folder}/1.wav"), &content);
            home.download(&format!("{index}/{folder}/{folder}.jpg"), picture(20));
            home.download(&format!("{index} together/{folder}.wav"), &content);
            home.download(&format!("{index} together/cover.jpg"), picture(20));
        }
        for (title, folder) in [(one, "A"), (two, "B")] {
            let mut book = wanted(title, 3);
            let apart = home.shelve(&index.to_string(), &book).await;
            assert_eq!(home.metadata(apart).await.title, title);
            assert_eq!(home.tracks(apart).await.len(), 1);
            assert!(home.has_cover(apart).await);
            // Another folder: this one has a place already.
            book.metadata.authors.insert(0, format!("Together {index}"));
            let together = home.shelve(&format!("{index} together"), &book).await;
            assert!(home.tracks(together).await[0].ends_with(&format!("/{folder}.wav")));
            // The picture may be the one of the other book.
            assert!(!home.has_cover(together).await);
        }
    }
    // Discs are in one folder, and the other books are not mixed with them.
    for (path, title) in [
        ("saga/Un/CD1/1.wav", "Le Vent"),
        ("saga/Un/CD2/1.wav", "Le Vent"),
        ("saga/Deux/1.wav", "La Pluie"),
        ("saga/Deux/2.wav", "La Pluie"),
    ] {
        home.download(path, wav(HOUR, &album(title)));
    }
    let item = home.shelve("saga", &wanted("Le Vent", 2)).await;
    let files = ["01 - 1.wav", "02 - 1.wav"].map(|name| format!("Zoé Durand/Le Vent/{name}"));
    assert_eq!(home.tracks(item).await, files);
}

#[tokio::test]
async fn files_stay_in_order() {
    let home = Home::new().await;
    // One second more for each: their sizes say which one is where.
    for (index, (path, track)) in
        [("CD2/1.wav", "1"), ("CD1/2.wav", "2"), ("CD1/1.wav", "1"), ("CD10/x.wav", "1")]
            .into_iter()
            .enumerate()
    {
        home.download(&format!("discs/{path}"), wav(100 + index, &[("TRCK", track)]));
    }
    for (index, (path, track)) in
        [("Fin.wav", "3"), ("Milieu.wav", "2/3"), ("Début.wav", "1")].into_iter().enumerate()
    {
        home.download(&format!("tags/{path}"), wav(100 + index, &[("TRCK", track)]));
    }
    for (index, part) in ["10", "9", "8"].into_iter().enumerate() {
        home.download(&format!("parts/Partie {part}/a.wav"), wav(100 + index, &[]));
    }
    for (source, order) in [
        ("discs", &[102, 101, 100, 103][..]),
        ("tags", &[102, 101, 100]),
        ("parts", &[102, 101, 100]),
    ] {
        let duration_ms = order.iter().sum::<i64>() * 1000;
        let item = home.shelve(source, &Wanted { duration_ms, ..wanted(source, 0) }).await;
        let found = home.server.app.db.read(move |c| {
            let sql = "select duration_ms / 1000 from file where item_id = ?1 order by position";
            let mut statement = c.prepare(sql)?;
            let rows = statement.query_map([item], |row| row.get(0))?;
            Ok(rows.collect::<rusqlite::Result<Vec<i64>>>()?)
        });
        assert_eq!(found.await.unwrap(), order, "{source}");
        // Without their tags they would be in the same order.
        let mut names = home.tracks(item).await;
        names.sort();
        assert_eq!(home.tracks(item).await, names, "{source}");
    }
}

#[tokio::test]
async fn what_is_in_the_library_stays_as_it_is() {
    let home = Home::new().await;
    home.download("a.wav", wav(3 * HOUR, &[]));
    let mine = [
        "ZOE DURAND/le phare/notes.txt",
        "ZOE DURAND/Le Phare (2)",
        "ZOE DURAND/Le Phare (3)/1.mp3",
    ];
    for path in mine {
        add(&home.library.join(path), "x");
    }
    fs::create_dir(home.library.join("ZOE DURAND/Le Phare (4)")).unwrap();
    let before = home.books();
    let item = home.shelve("a.wav", &wanted("Le Phare", 3)).await;
    assert_eq!(home.tracks(item).await, ["ZOE DURAND/Le Phare (5)/a.wav"]);
    let mut after = home.books();
    after.retain(|path, _| !path.starts_with("ZOE DURAND/Le Phare (5)/"));
    assert_eq!(after, before);
}

#[tokio::test]
async fn names_that_come_from_strangers_stay_in_the_library() {
    let home = Home::new().await;
    home.download("a.wav", wav(3 * HOUR, &[]));
    let count = || {
        let states = states(home.library.parent().unwrap());
        states.keys().filter(|path| !path.ends_with('/')).count()
    };
    let before = count();
    for (author, title) in [
        ("../..", "../../../evil"),
        ("/etc", "/etc/passwd"),
        ("CON", "aux.txt"),
        ("CD 1", ".hidden"),
        (&"é".repeat(400), &"Long ".repeat(400)),
        ("\u{202e}rab\0", "Le\nPhare."),
        ("", ""),
    ] {
        let mut book = wanted(title, 3);
        book.metadata.authors = vec![author.to_owned()];
        let item = home.shelve("a.wav", &book).await;
        for name in home.tracks(item).await[0].split('/') {
            assert!(!name.is_empty() && name.len() <= 143, "{name}");
            assert!(!name.starts_with(['.', ' ']) && !name.ends_with(['.', ' ']), "{name}");
            assert!(!name.contains(|c: char| c.is_control() || "<>:\"\\|?*".contains(c)), "{name}");
        }
    }
    // The sound and the metadata of the seven books, the file by which the library is recognised,
    // and nothing else anywhere.
    assert_eq!(count(), before + 14 + 1);
    home.scan().await;
    assert_eq!(home.count("select count(*) from item where missing_at is null").await, 7);
}

#[tokio::test]
async fn only_plain_files_are_taken() {
    let home = Home::new().await;
    home.download("secret/other.wav", wav(HOUR, &[]));
    home.download("secret/cover.jpg", picture(20));
    let place = home.downloads.join("Le Phare");
    for (path, content) in [
        ("1.wav", wav(HOUR, &[])),
        (".2.wav", wav(HOUR, &[])),
        ("lost+found/2.wav", wav(HOUR, &[])),
        ("setup.exe", b"MZ".to_vec()),
        ("book.zip", b"PK".to_vec()),
        ("metadata.json", br#"{ "title": "Un autre" }"#.to_vec()),
        ("cover.png", b"MZ is a program".to_vec()),
    ] {
        add(&place.join(path), content);
    }
    symlink("../secret/other.wav", place.join("2.wav")).unwrap();
    symlink("../secret/cover.jpg", place.join("folder.jpg")).unwrap();
    symlink("../secret", place.join("more")).unwrap();
    symlink(".", place.join("again")).unwrap();
    // Reading it would wait for ever.
    let is_made = Command::new("mkfifo").arg(place.join("3.wav")).status();
    assert!(is_made.unwrap().success());

    let item = home.shelve("Le Phare", &wanted("Le Phare", 1)).await;
    let names = ["1.wav", "metadata.json"].map(|name| format!("Zoé Durand/Le Phare/{name}"));
    assert_eq!(home.names(), names);
    assert_eq!(home.metadata(item).await.title, "Le Phare");

    symlink("Le Phare", home.downloads.join("link")).unwrap();
    let answer = home.try_shelve("link", &wanted("Le Vent", 1)).await.unwrap();
    assert_eq!(answer, Refused("no_audio"));
}

#[tokio::test]
async fn the_only_picture_is_a_cover_if_the_sound_has_none() {
    let home = Home::new().await;
    for (source, pictures, has_cover) in [
        ("one", &["scan.jpg"][..], true),
        ("two", &["a.jpg", "b.jpg"], false),
        ("best", &["a.jpg", "Front.jpg"], true),
    ] {
        home.download(&format!("{source}/1.wav"), wav(HOUR, &[]));
        for picture in pictures {
            home.download(&format!("{source}/scans/{picture}"), self::picture(20));
        }
        let item = home.shelve(source, &wanted(source, 1)).await;
        assert_eq!(home.has_cover(item).await, has_cover, "{source}");
    }
}

#[tokio::test]
async fn what_may_pass_is_an_error_and_not_a_refusal() {
    let home = Home::new().await;
    let book = wanted("Le Phare", 1);
    // Not downloaded to the end.
    home.download("a/1.wav", wav(HOUR, &[]));
    home.download("a/2.wav.part", "");
    assert!(matches!(home.try_shelve("a", &book).await, Err(Error::Conflict(_))));
    // Not there yet.
    assert!(matches!(home.try_shelve("b", &book).await, Err(Error::Io(_))));
    // The server stops.
    home.download("c.wav", wav(HOUR, &[]));
    let stop = Stop::default();
    stop.now();
    let answer = home.shelve_from(&home.downloads.join("c.wav"), &book, Trust::Nobody, stop).await;
    assert!(matches!(answer, Err(Error::Interrupted)));
    assert_eq!(home.names(), [""; 0]);

    // The disk of the library left.
    home.shelve("c.wav", &book).await;
    let away = home.library.with_extension("away");
    fs::rename(&home.library, &away).unwrap();
    assert!(matches!(home.try_shelve("c.wav", &wanted("Le Vent", 1)).await, Err(Error::Io(_))));
    fs::create_dir(&home.library).unwrap();
    let answer = home.try_shelve("c.wav", &wanted("Le Vent", 1)).await;
    assert!(matches!(answer, Err(Error::OtherFolder { .. })), "{answer:?}");
    assert_eq!(home.names(), [""; 0]);
    fs::remove_dir(&home.library).unwrap();
    fs::rename(&away, &home.library).unwrap();
    home.shelve("c.wav", &wanted("Le Vent", 1)).await;

    // The administrator took the folder out of the library.
    home.write("delete from library_folder").await;
    let task = Task { id: 0, key: String::new(), payload: Value::Null, stop: Stop::default() };
    let source = home.downloads.join("c.wav");
    let answer = shelve(&home.server.app, &task, &source, &book, 1, Trust::Nobody).await;
    assert!(matches!(answer, Err(Error::NotFound)));
}

#[tokio::test]
async fn somebody_may_remove_the_only_book() {
    let home = Home::new().await;
    // The scan knows a book that moved by the sizes of its files.
    for (more, name) in [(0, "a.wav"), (30, "b.wav"), (60, "c.wav")] {
        home.download(name, wav(3 * HOUR + more, &[]));
    }
    home.shelve("a.wav", &wanted("Le Phare", 3)).await;
    // The folder of the author is still there.
    fs::remove_dir_all(home.library.join("Zoé Durand/Le Phare")).unwrap();
    home.shelve("b.wav", &wanted("Le Vent", 3)).await;
    // Nothing is left but the file by which the folder is recognised.
    fs::remove_dir_all(home.library.join("Zoé Durand")).unwrap();
    home.shelve("c.wav", &wanted("La Pluie", 3)).await;
    home.scan().await;
    assert_eq!(home.state().await, (vec![], 2));
    assert_eq!(home.count("select count(*) from item").await, 3);
}

/// Two books in a library where Chapiton wrote, and two others to add.
async fn two_books() -> Home {
    let home = Home::new().await;
    for (more, name) in [(0, "a.wav"), (30, "b.wav"), (60, "c.wav"), (90, "d.wav")] {
        home.download(name, wav(3 * HOUR + more, &[]));
    }
    home.shelve("a.wav", &wanted("Le Phare", 3)).await;
    home.shelve("b.wav", &wanted("Le Vent", 3)).await;
    home.scan().await;
    assert_eq!(home.state().await, (vec![], 0));
    home
}

#[tokio::test]
async fn another_folder_in_the_place_of_the_library_changes_nothing() {
    let home = two_books().await;
    let (away, book) = (home.library.with_extension("away"), wanted("La Pluie", 3));
    let ours = fs::read(home.library.join(IDENTITY)).unwrap();
    for (files, reason) in [
        (&[][..], EMPTY),
        (&[(".hidden", &b""[..])], EMPTY),
        (&[("Autre/1.mp3", PLAIN)], UNKNOWN),
        (&[("Autre/1.mp3", PLAIN), (IDENTITY, b"8\n")], UNKNOWN),
        (&[(IDENTITY, b"8\n")], UNKNOWN),
        // Only the start of the number.
        (&[("Autre/1.mp3", PLAIN), (IDENTITY, &ours[..3])], UNKNOWN),
    ] {
        fs::rename(&home.library, &away).unwrap();
        fs::create_dir(&home.library).unwrap();
        for (path, content) in files {
            add(&home.library.join(path), content);
        }
        settle(&home.library);
        let before = states(&home.library);
        home.scan().await;
        assert_eq!(home.state().await, (vec![reason.to_owned()], 0));
        assert_eq!(home.count("select count(*) from item").await, 2);
        let answer = home.try_shelve("c.wav", &book).await;
        assert!(matches!(answer, Err(Error::OtherFolder { .. })), "{answer:?}");
        assert_eq!(states(&home.library), before);

        fs::remove_dir_all(&home.library).unwrap();
        fs::rename(&away, &home.library).unwrap();
        home.scan().await;
        assert_eq!(home.state().await, (vec![], 0));
    }

    // A copy on a new disk has the file too.
    fs::rename(&home.library, &away).unwrap();
    let copy = Command::new("cp").arg("-Rp").args([&away, &home.library]).status();
    assert!(copy.unwrap().success());
    home.scan().await;
    assert_eq!(home.state().await, (vec![], 0));
    home.shelve("c.wav", &book).await;
    assert_eq!(fs::read(home.library.join(IDENTITY)).unwrap(), ours);
}

/// Somebody accepted the folder under a disk where Chapiton cannot write, and the disk left again.
#[tokio::test]
async fn a_number_without_books_is_not_learned() {
    let home = two_books().await;
    home.forget().await;
    home.scan().await;
    assert_eq!(home.state().await, (vec![], 0));
    let away = home.library.with_extension("away");
    fs::rename(&home.library, &away).unwrap();
    add(&home.library.join(IDENTITY), "8\n");
    home.scan().await;
    assert_eq!(home.state().await, (vec![UNKNOWN.to_owned()], 0));
    let answer = home.try_shelve("c.wav", &wanted("La Pluie", 3)).await;
    assert!(matches!(answer, Err(Error::OtherFolder { .. })), "{answer:?}");
    fs::remove_dir_all(&home.library).unwrap();
    fs::rename(&away, &home.library).unwrap();
    home.scan().await;
    assert_eq!((home.state().await, home.count(NUMBERS).await), ((vec![], 0), 0));
}

/// It has books with the same names, and Chapiton knows no number for its own folder.
#[tokio::test]
async fn the_disk_of_another_server_is_not_learned() {
    let home = two_books().await;
    home.forget().await;
    let book = home.names().remove(0);
    let away = home.library.with_extension("away");
    for files in [&["Autre/1.mp3"][..], &["Autre/1.mp3", &book]] {
        fs::rename(&home.library, &away).unwrap();
        files.iter().for_each(|file| add(&home.library.join(file), PLAIN));
        add(&home.library.join(IDENTITY), "8\n");
        settle(&home.library);
        let before = states(&home.library);
        home.scan().await;
        assert_eq!(home.state().await, (vec![UNKNOWN.to_owned()], 0));
        assert!(home.try_shelve("c.wav", &wanted("La Pluie", 3)).await.is_err());
        assert_eq!((states(&home.library), home.count(NUMBERS).await), (before, 0));
        fs::remove_dir_all(&home.library).unwrap();
        fs::rename(&away, &home.library).unwrap();
        home.scan().await;
        assert_eq!((home.state().await, home.count(NUMBERS).await), ((vec![], 0), 0));
    }

    // Somebody arranged the folders since the last scan: the new book tells the number.
    fs::rename(home.library.join("Zoé Durand"), home.library.join("Durand")).unwrap();
    home.shelve("c.wav", &wanted("La Pluie", 3)).await;
    assert_eq!(home.count(NUMBERS).await, 1);
    home.scan().await;
    assert_eq!(home.state().await, (vec![], 0));
    assert_eq!(home.count("select count(*) from item").await, 3);
}

/// The backup is from before the number, and somebody changed the folder since.
#[tokio::test]
async fn one_book_that_is_still_there_is_enough_to_learn_a_number() {
    let forget = "delete from setting where key like 'folder.%'";
    let home = two_books().await;
    let rename = |from: &str, to: &str| {
        fs::rename(home.library.join(from), home.library.join(to)).unwrap();
    };
    home.write(forget).await;
    rename("Zoé Durand/Le Phare", "Le Phare");
    home.scan().await;
    assert_eq!((home.state().await, home.count(NUMBERS).await), ((vec![], 0), 1));

    // Both have moved: a person has to say it, and nothing is lost.
    home.write(forget).await;
    rename("Le Phare", "Un");
    rename("Zoé Durand", "Deux");
    home.scan().await;
    assert_eq!(home.state().await, (vec![UNKNOWN.to_owned()], 0));
    assert_eq!(home.accept(&home.library).await, StatusCode::NO_CONTENT);
    home.scan().await;
    assert_eq!((home.state().await, home.count(NUMBERS).await), ((vec![], 0), 1));
    assert_eq!(home.count("select count(*) from item").await, 2);

    // Nobody expects a book that is missing.
    for name in ["Un", "Deux"] {
        fs::remove_dir_all(home.library.join(name)).unwrap();
    }
    home.scan().await;
    assert_eq!(home.state().await, (vec![], 2));
    home.write(forget).await;
    home.scan().await;
    assert_eq!((home.state().await, home.count(NUMBERS).await), ((vec![], 2), 1));
}

/// Only an administrator says that a file by which nothing is recognised may go.
#[tokio::test]
async fn a_hidden_file_without_a_number_stays_until_somebody_accepts() {
    let home = two_books().await;
    let file = home.library.join(IDENTITY);
    for (source, title, content) in [("c.wav", "La Pluie", "12"), ("d.wav", "La Brume", "")] {
        home.forget().await;
        fs::write(&file, content).unwrap();
        home.shelve(source, &wanted(title, 3)).await;
        home.scan().await;
        assert_eq!(fs::read_to_string(&file).unwrap(), content);
        assert_eq!((home.state().await, home.count(NUMBERS).await), ((vec![], 0), 0));
        assert_eq!(home.accept(&home.library).await, StatusCode::NO_CONTENT);
        assert_ne!(fs::read_to_string(&file).unwrap(), content);
        assert_eq!(home.count(NUMBERS).await, 1);
    }
}

#[tokio::test]
async fn the_error_names_the_library_and_its_folder() {
    let home = two_books().await;
    fs::remove_dir_all(&home.library).unwrap();
    fs::create_dir(&home.library).unwrap();
    let error = home.try_shelve("c.wav", &wanted("La Pluie", 3)).await.unwrap_err().to_string();
    for word in ["Livres", home.library.to_str().unwrap(), "bring its disk back", "accept"] {
        assert!(error.contains(word), "{error}");
    }
}

#[tokio::test]
async fn an_administrator_accepts_a_folder_as_it_is() {
    let home = two_books().await;
    let (away, file) = (home.library.with_extension("away"), home.library.join(IDENTITY));
    let before = fs::read(&file).unwrap();
    let there = "select sum(id) from item where missing_at is null";
    let books = home.count(there).await;

    // Copied without the hidden files.
    fs::remove_file(&file).unwrap();
    home.scan().await;
    assert_eq!(home.state().await, (vec![UNKNOWN.to_owned()], 0));
    assert_eq!(home.accept(&home.library).await, StatusCode::NO_CONTENT);
    let ours = fs::read(&file).unwrap();
    assert_ne!(ours, before);
    // At once, and not in six hours.
    let soon = "select count(*) from job where kind = 'scan' and run_at / 1000 <= unixepoch()";
    assert_eq!(home.count(soon).await, 1);
    home.scan().await;
    assert_eq!(home.state().await, (vec![], 0));

    // The disk is away, and somebody accepts the folder under it.
    fs::rename(&home.library, &away).unwrap();
    assert_eq!(home.accept(&home.library).await, StatusCode::BAD_REQUEST);
    fs::create_dir(&home.library).unwrap();
    assert_eq!(home.accept(&home.library).await, StatusCode::NO_CONTENT);
    home.scan().await;
    assert_eq!(home.state().await, (vec![], 2));
    home.shelve("d.wav", &wanted("La Brume", 3)).await;
    // It comes back: its books are there again, and it keeps its number.
    fs::remove_dir_all(&home.library).unwrap();
    fs::rename(&away, &home.library).unwrap();
    home.scan().await;
    assert_eq!(home.state().await, (vec![UNKNOWN.to_owned()], 2));
    assert_eq!(home.accept(&home.library).await, StatusCode::NO_CONTENT);
    home.scan().await;
    assert_eq!(home.state().await, (vec![], 1));
    assert_eq!((home.count(there).await, fs::read(&file).unwrap()), (books, ours));

    // Emptied by hand, with the hidden file.
    fs::remove_dir_all(&home.library).unwrap();
    fs::create_dir(&home.library).unwrap();
    home.scan().await;
    assert_eq!(home.state().await, (vec![EMPTY.to_owned()], 1));
    assert_eq!(home.accept(&home.library).await, StatusCode::NO_CONTENT);
    home.scan().await;
    assert_eq!(home.state().await, (vec![], 3));

    // It is not a folder of this library, and then it is the only one.
    assert_eq!(home.accept(&away).await, StatusCode::NOT_FOUND);
    assert_eq!(home.count(NUMBERS).await, 1);
    fs::create_dir(&away).unwrap();
    let uri = format!("/api/v1/libraries/{}", home.id);
    let folders = Some(json!({ "folders": [away] }));
    let answer = home.server.call(&home.server.admin, Method::PATCH, &uri, folders).await;
    assert_eq!((answer.0, home.count(NUMBERS).await), (StatusCode::OK, 0));
}

/// The database knows less than the disk, or something else.
#[tokio::test]
async fn an_old_backup_learns_the_number_of_the_folder() {
    let home = two_books().await;
    let number = async || -> String {
        let sql = "select value from setting where key like 'folder.%'";
        let read = home.server.app.db.read(move |c| Ok(c.query_row(sql, [], |row| row.get(0))?));
        read.await.unwrap()
    };
    let known = number().await;
    // From before the first book that Chapiton wrote.
    home.write("delete from setting where key like 'folder.%'").await;
    home.scan().await;
    assert_eq!(number().await, known);
    // From before somebody accepted this folder.
    home.write("update setting set value = '8' where key like 'folder.%'").await;
    home.scan().await;
    assert_eq!(home.state().await, (vec![UNKNOWN.to_owned()], 0));
    assert_eq!(home.accept(&home.library).await, StatusCode::NO_CONTENT);
    home.scan().await;
    assert_eq!((home.state().await, number().await), ((vec![], 0), known));
    let uri = format!("/api/v1/libraries/{}?lose_positions=true", home.id);
    let answer = home.server.call(&home.server.admin, Method::DELETE, &uri, None).await;
    assert_eq!((answer.0, home.count(NUMBERS).await), (StatusCode::NO_CONTENT, 0));
}

/// Only the folder of an author can be written, as on some shares.
#[tokio::test]
async fn a_library_that_cannot_be_written_has_no_number() {
    let home = Home::new().await;
    for (more, name) in [(0, "a.wav"), (30, "b.wav")] {
        home.download(name, wav(3 * HOUR + more, &[]));
    }
    let author = home.library.join("Zoé Durand");
    fs::create_dir(&author).unwrap();
    let set = |mode| fs::set_permissions(&home.library, fs::Permissions::from_mode(mode)).unwrap();
    set(0o555);
    if File::create(home.library.join("test")).is_ok() {
        // Nothing stops the root user.
        return;
    }
    home.shelve("a.wav", &wanted("Le Phare", 3)).await;
    home.scan().await;
    assert_eq!((home.state().await, home.count(NUMBERS).await), ((vec![], 0), 0));
    // It could be written once.
    home.write("insert into setting select 'folder.' || id, '8' from library_folder").await;
    home.scan().await;
    assert_eq!(home.state().await, (vec![UNKNOWN.to_owned()], 0));
    assert_eq!(home.accept(&home.library).await, StatusCode::NO_CONTENT);
    assert_eq!(home.count(NUMBERS).await, 0);
    home.shelve("b.wav", &wanted("Le Vent", 3)).await;

    set(0o755);
    fs::remove_dir_all(&author).unwrap();
    set(0o555);
    home.scan().await;
    assert_eq!(home.state().await, (vec![EMPTY.to_owned()], 0));
    let (status, answer) = home.try_accept(&home.library).await;
    let words = answer["error"].as_str().unwrap();
    assert_eq!(status, StatusCode::CONFLICT);
    // The two ways out, and the second one is taken below.
    assert!(words.contains("bring the disk back") && words.contains("let Chapiton write"));
    set(0o755);
    assert_eq!(home.accept(&home.library).await, StatusCode::NO_CONTENT);
    home.scan().await;
    assert_eq!(home.state().await, (vec![], 2));
}

#[tokio::test]
async fn a_missing_book_that_comes_back_keeps_its_positions() {
    let home = Home::new().await;
    home.download("a.wav", wav(3 * HOUR, &[]));
    home.download("b.wav", wav(3 * HOUR + 60, &[]));
    home.download("c.wav", wav(3 * HOUR + 90, &[]));
    let item = home.shelve("a.wav", &wanted("Le Phare", 3)).await;
    home.shelve("c.wav", &wanted("Le Vent", 3)).await;
    let write = home.server.app.db.write(move |t| {
        t.execute(
            "insert into progress (user_id, item_id, position_ms, listened_at, started_at)
             values (?1, ?2, 5000, 1, 1)",
            [LISTENER, item],
        )?;
        Ok(())
    });
    write.await.unwrap();
    fs::remove_dir_all(home.library.join("Zoé Durand/Le Phare")).unwrap();
    home.scan().await;
    assert_eq!(home.count("select id from item where missing_at is not null").await, item);

    // Another copy, in the same place.
    assert_eq!(home.shelve("b.wav", &wanted("Le Phare", 3)).await, item);
    assert_eq!(home.count("select count(*) from item where missing_at is not null").await, 0);
    assert_eq!(home.count("select position_ms from progress").await, 5000);
}

/// Another disk of this machine, where nothing can be linked.
fn other_disk(library: &Path) -> Option<TempDir> {
    let disk = std::env::var_os("CHAPITON_TEST_DISK").unwrap_or("/dev/shm".into());
    let dir = TempDir::new_in(disk).ok()?;
    let [here, there] = [library, dir.path()].map(|path| fs::metadata(path).unwrap().dev());
    (here != there).then_some(dir)
}

#[tokio::test]
async fn a_book_of_another_disk_is_copied() {
    let home = Home::new().await;
    let Some(disk) = other_disk(&home.library) else { return };
    let sounds = [wav(HOUR, &album("Le Phare")), wav(2 * HOUR, &album("Le Phare"))];
    for (name, content) in ["1.wav", "2.wav"].iter().zip(&sounds) {
        add(&disk.path().join(name), content);
    }
    let before = states(disk.path());
    let book = wanted("Le Phare", 3);
    let answer = home.shelve_from(disk.path(), &book, Trust::Nobody, Stop::default()).await;
    let Ok(Shelved::Done(item)) = answer else { panic!("{answer:?}") };
    assert_eq!(home.count("select duration_ms / 1000 from item").await, 3 * HOUR as i64);
    for (path, content) in home.tracks(item).await.iter().zip(&sounds) {
        assert_eq!(&fs::read(home.library.join(path)).unwrap(), content);
        assert_eq!(fs::metadata(home.library.join(path)).unwrap().nlink(), 1);
    }
    assert_eq!(states(disk.path()), before);
}
