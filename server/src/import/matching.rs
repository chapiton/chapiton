//! Finds the books of the other server here.
//!
//! A position is a place in a recording. So the durations must agree, whatever
//! else does, and a book that may be one of two is no match.

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    path::Path,
};

use rusqlite::{Connection, Row};
use serde::{Deserialize, Serialize};

use super::source::{self, Source};
use crate::{
    Error, Result,
    app::App,
    jobs::{self, Task},
    scan::names::writers,
    text::key,
};

/// Two programs do not measure the same files the same way, and another edition
/// of the same recording has other credits.
const TOLERANCE_MS: i64 = 60 * 1000;
/// Of a long book, as a part of its duration.
const TOLERANCE_PART: i64 = 100;
/// Between two copies of one recording, in one file or in many.
const COPY_MS: i64 = 10 * 1000;
const MAX_BOOKS: usize = 100_000;
/// Of the books that are not here, those that are named.
const MAX_LEFT_OUT: usize = 200;
/// Of folders inside folders.
const MAX_DEPTH: usize = 32;

/// Each one gives the number and the duration of a book.
pub const BY_ASIN: &str = "select id, duration_ms from item where asin = ?1";
pub const BY_PATH: &str = "select item.id, duration_ms, library_folder.path
     from library_folder cross join item on folder_id = library_folder.id and item.path = ?1";
pub const BY_TITLE: &str = "select id, duration_ms, author from item where match_key = ?1";
/// Without an index, so once for a whole page of the other server.
const WITH_ISBN: &str = "select id, duration_ms, isbn from item where isbn is not null";

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    NotFound,
    /// It may be several books here, or several books there may be this one.
    Several,
    /// Here is only a recording that is shorter or longer.
    OtherDuration,
    /// An ebook, or a book without its files.
    NoAudio,
    /// It has no number there, or one of its texts is too long.
    Unreadable,
}

#[derive(Serialize, Deserialize)]
pub struct LeftOut {
    title: String,
    author: String,
    reason: Reason,
}

#[derive(Serialize, Deserialize)]
pub struct Library {
    name: String,
    /// Its episodes are not brought here.
    podcasts: bool,
    books: usize,
    /// Those that are also here.
    found: usize,
    /// Why its books were not read, or empty.
    error: String,
}

/// From the best one to the weakest.
#[derive(Clone, Copy, PartialEq)]
enum Proof {
    Asin,
    Isbn,
    Path,
    Title,
}

struct Match {
    item: i64,
    proof: Proof,
}

type Outcome = std::result::Result<Match, Reason>;

/// Where a book of the other server is here.
struct Place {
    library: usize,
    found: Match,
    /// There, as what follows.
    duration_ms: i64,
    title: String,
    author: String,
}

/// What became of every book of the other server.
#[derive(Default)]
pub struct Books {
    places: HashMap<String, Option<Place>>,
    pub libraries: Vec<Library>,
    /// The first ones.
    pub left_out: Vec<LeftOut>,
}

impl Books {
    /// Reads the libraries page by page. `task` is the job that does it, if it
    /// is one: it gets the first half of the progress.
    pub async fn read(app: &App, source: &Source, task: Option<&Task>) -> Result<Self> {
        let mut books = Self::default();
        let libraries = source.libraries().await?;
        for (rank, library) in libraries.iter().enumerate() {
            let podcasts = library.kind.text == "podcast";
            let error = match library {
                source::Library { id, .. } if id.is_empty() => source::NO_NUMBER,
                source::Library { name, .. } if name.is_cut => source::LONG_NAME,
                _ => "",
            };
            books.libraries.push(Library {
                name: library.name.text.clone(),
                podcasts,
                books: 0,
                found: 0,
                error: error.to_owned(),
            });
            if podcasts || !error.is_empty() {
                continue;
            }
            for page in 0.. {
                let answer = source.books(&library.id, page).await?;
                let mut new = answer.results.unwrap_or_default();
                for book in new.extract_if(.., |book| book.id.is_empty()) {
                    books.libraries[rank].books += 1;
                    books.leave_out(book.title, book.author, Reason::Unreadable);
                }
                new.retain(|book| !books.places.contains_key(&book.id));
                // Rather than counting: a server may give smaller pages than
                // asked for, or always the same one.
                if new.is_empty() {
                    break;
                }
                let found = app.db.read(move |connection| find_all(connection, new)).await?;
                for (book, outcome) in found {
                    books.add(rank, book, outcome);
                }
                if books.places.len() > MAX_BOOKS {
                    return Err(Error::Service("there are more than 100,000 books".to_owned()));
                }
                let read = books.libraries[rank].books as f64;
                if let Some(task) = task {
                    task.stop.check()?;
                    let part = rank as f64 + (read / answer.total.max(read)).min(1.0);
                    let progress = 500.0 * part / libraries.len() as f64;
                    jobs::report(app, task, progress as u16).await?;
                }
                if answer.total > 0.0 && read >= answer.total {
                    break;
                }
            }
        }
        books.leave_shared();
        Ok(books)
    }

    /// The book here that has this number there.
    pub fn here(&self, book: &str) -> Option<i64> {
        self.places.get(book)?.as_ref().map(|place| place.found.item)
    }

    fn add(&mut self, library: usize, book: source::Book, outcome: Outcome) {
        self.libraries[library].books += 1;
        let place = match outcome {
            Ok(found) => {
                self.libraries[library].found += 1;
                let source::Book { title, author, duration_ms, .. } = book;
                Some(Place { library, found, duration_ms, title, author })
            }
            Err(reason) => {
                self.leave_out(book.title, book.author, reason);
                None
            }
        };
        self.places.insert(book.id, place);
    }

    fn leave_out(&mut self, title: String, author: String, reason: Reason) {
        if self.left_out.len() < MAX_LEFT_OUT {
            self.left_out.push(LeftOut { title, author, reason });
        }
    }

    /// Several books there may look like one book here: two volumes that have
    /// the same title or the same ISBN, when only one of them is here. Their
    /// title proves nothing then. A better proof does, but only for copies of
    /// one recording.
    fn leave_shared(&mut self) {
        // How many, and the shortest and the longest that have a better proof.
        let mut claims: HashMap<i64, (usize, i64, i64)> = HashMap::new();
        for place in self.places.values().flatten() {
            let (count, shortest, longest) =
                claims.entry(place.found.item).or_insert((0, i64::MAX, 0));
            *count += 1;
            if place.found.proof != Proof::Title {
                *shortest = place.duration_ms.min(*shortest);
                *longest = place.duration_ms.max(*longest);
            }
        }
        let is_shared = |place: &Place| {
            let (count, shortest, longest) = claims[&place.found.item];
            count > 1 && (place.found.proof == Proof::Title || longest - shortest > COPY_MS)
        };
        let mut shared = Vec::new();
        for entry in self.places.values_mut() {
            if let Some(place) = entry.take_if(|place| is_shared(place)) {
                self.libraries[place.library].found -= 1;
                shared.push((place.title, place.author));
            }
        }
        shared.sort_unstable();
        for (title, author) in shared {
            self.leave_out(title, author, Reason::Several);
        }
    }
}

/// A book here that may be the one: its number and its duration.
type Candidate = (i64, i64);

fn find_all(
    connection: &Connection,
    books: Vec<source::Book>,
) -> Result<Vec<(source::Book, Outcome)>> {
    let isbns = with_isbn(connection, &books)?;
    let mut found = Vec::with_capacity(books.len());
    for book in books {
        let outcome = find(connection, &book, &isbns)?;
        found.push((book, outcome));
    }
    Ok(found)
}

fn find(
    connection: &Connection,
    book: &source::Book,
    isbns: &HashMap<String, Vec<Candidate>>,
) -> Result<Outcome> {
    if book.is_cut {
        return Ok(Err(Reason::Unreadable));
    }
    if book.duration_ms <= 0 {
        return Ok(Err(Reason::NoAudio));
    }
    let mut several: Option<BTreeSet<i64>> = None;
    let mut other_duration = false;
    for proof in [Proof::Asin, Proof::Isbn, Proof::Path, Proof::Title] {
        let mut here = match proof {
            Proof::Asin => with_asin(connection, book)?,
            Proof::Isbn => isbns.get(&isbn(&book.isbn)).cloned().unwrap_or_default(),
            Proof::Path => with_path(connection, book)?,
            Proof::Title => with_title(connection, book)?,
        };
        let all = here.len();
        here.retain(|(_, duration)| same_duration(*duration, book.duration_ms));
        other_duration |= here.len() < all;
        // The next proofs only choose between those that a better one gave.
        here.retain(|(item, _)| several.as_ref().is_none_or(|several| several.contains(item)));
        match here[..] {
            [] => {}
            [(item, _)] => return Ok(Ok(Match { item, proof })),
            _ => several = Some(here.into_iter().map(|(item, _)| item).collect()),
        }
    }
    Ok(Err(match several {
        Some(_) => Reason::Several,
        None if other_duration => Reason::OtherDuration,
        None => Reason::NotFound,
    }))
}

/// Whether they may be two copies of one recording.
pub fn same_duration(here: i64, there: i64) -> bool {
    here > 0 && (here - there).abs() <= TOLERANCE_MS.max(here / TOLERANCE_PART)
}

fn candidate(row: &Row) -> rusqlite::Result<Candidate> {
    Ok((row.get(0)?, row.get(1)?))
}

fn with_asin(connection: &Connection, book: &source::Book) -> Result<Vec<Candidate>> {
    let asin = book.asin.to_uppercase();
    if asin.is_empty() {
        return Ok(Vec::new());
    }
    let mut statement = connection.prepare_cached(BY_ASIN)?;
    Ok(statement.query_map([asin], candidate)?.collect::<rusqlite::Result<_>>()?)
}

/// The books here that have an ISBN of one of these.
fn with_isbn(
    connection: &Connection,
    books: &[source::Book],
) -> Result<HashMap<String, Vec<Candidate>>> {
    let mut found: HashMap<_, Vec<_>> = books
        .iter()
        .map(|book| (isbn(&book.isbn), Vec::new()))
        .filter(|(isbn, _)| !isbn.is_empty())
        .collect();
    if found.is_empty() {
        return Ok(found);
    }
    let mut statement = connection.prepare_cached(WITH_ISBN)?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let number = isbn(row.get_ref(2)?.as_str().map_err(rusqlite::Error::from)?);
        if let Some(books) = found.get_mut(&number) {
            books.push(candidate(row)?);
        }
    }
    Ok(found)
}

/// The nine digits that name the book, in the old form of 10 characters as in
/// the new one of 13. Empty if it is not an ISBN.
pub fn isbn(text: &str) -> String {
    let written: String = text.chars().filter(char::is_ascii_alphanumeric).collect();
    let digits = match written.len() {
        10 => &written[..9],
        13 if written.starts_with("978") => &written[3..12],
        // There is no old form of these.
        13 if written.starts_with("979") => &written[..12],
        _ => "",
    };
    // Zeros only fill the field.
    let is_number = digits.bytes().all(|byte| byte.is_ascii_digit());
    let is_filled = digits.bytes().any(|byte| byte != b'0');
    if is_number && is_filled { digits.to_owned() } else { String::new() }
}

/// The two servers often read the same folder, seen from another place. The end
/// of the two paths must be the same, as far as the folder of either library:
/// "Volume 1" alone is in many series.
fn with_path(connection: &Connection, book: &source::Book) -> Result<Vec<Candidate>> {
    let in_library = book.path_in_library.trim_matches('/');
    if in_library.is_empty() {
        return Ok(Vec::new());
    }
    let path = book.path.trim_matches('/');
    let path = if Path::new(path).ends_with(in_library) { path } else { in_library };
    let mut statement = connection.prepare_cached(BY_PATH)?;
    let mut found = Vec::new();
    let ends = std::iter::successors(Some(path), |path| Some(path.split_once('/')?.1));
    for end in ends.take(MAX_DEPTH) {
        let mut rows = statement.query([end])?;
        while let Some(row) = rows.next()? {
            let folder = row.get_ref(2)?.as_str().map_err(rusqlite::Error::from)?;
            if Path::new(folder).join(end).ends_with(in_library) {
                found.push(candidate(row)?);
            }
        }
    }
    Ok(found)
}

fn with_title(connection: &Connection, book: &source::Book) -> Result<Vec<Candidate>> {
    let title = key(&book.title);
    let authors = authors(&book.author);
    if title.is_empty() || authors.is_empty() {
        return Ok(Vec::new());
    }
    let mut statement = connection.prepare_cached(BY_TITLE)?;
    let mut rows = statement.query([title])?;
    let mut found = Vec::new();
    while let Some(row) = rows.next()? {
        let same_author = !authors.is_disjoint(&self::authors(&row.get::<_, String>(2)?));
        if same_author && !another_volume(connection, row.get(0)?, &book.series)? {
            found.push(candidate(row)?);
        }
    }
    Ok(found)
}

fn authors(names: &str) -> HashSet<String> {
    let names = names.split([',', ';', '&']).map(str::trim).filter(|name| !name.is_empty());
    let names: Vec<_> = names.map(str::to_owned).collect();
    // The other server also names the translator, who may have a book of this title here.
    writers(&names).iter().map(|name| key(name)).collect()
}

/// Whether both servers put the book in the same series, with another number.
fn another_volume(connection: &Connection, item: i64, series: &str) -> Result<bool> {
    let number = |label: &str| label.trim().trim_start_matches('0').to_owned();
    let there: HashMap<_, _> = series
        .split(", ")
        .filter_map(|volume| volume.rsplit_once('#'))
        .map(|(name, label)| (key(name), number(label)))
        .collect();
    if there.is_empty() {
        return Ok(false);
    }
    let mut statement = connection.prepare_cached(
        "select key, label from item_series join series on series.id = series_id
         where item_id = ?1 and label <> ''",
    )?;
    let mut rows = statement.query([item])?;
    while let Some(row) = rows.next()? {
        let (name, label): (String, String) = (row.get(0)?, row.get(1)?);
        if there.get(&name).is_some_and(|there| *there != number(&label)) {
            return Ok(true);
        }
    }
    Ok(false)
}
