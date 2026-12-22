//! One search box for the books, the people and the series.

use axum::{
    Json,
    extract::{Query, State},
};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

use super::names::{Person, Series};
use crate::{
    Result,
    catalog::{Item, item_columns},
    db::Db,
    text::{fold, sort_key},
};

/// Of the typed text, in characters. The rest of it is not read.
const MAX_TYPED: usize = 200;
const MAX_WORDS: usize = 12;
/// In each group of the answer. Whoever needs more adds a word.
const MAX_FOUND: u32 = 50;
/// Letters of a word such as "le" or "de", which is in too many books to tell
/// anything, and is too close to other words to be corrected.
const SHORT: usize = 3;
/// Digits of the number of a volume. Longer ones are something else.
const MAX_NUMBER: usize = 6;

/// Every list below only reads the books that the index names: "cross join"
/// keeps SQLite from doing the opposite.
///
/// Titles that start with what was typed come first, then the order of titles.
pub const BY_TITLE: &str = concat!(
    "select ",
    item_columns!(),
    " from item_search cross join item on item.id = item_search.rowid
     where item_search match ?1 and (?2 is null or item.library_id = ?2)
     order by substr(item.sort_title, 1, length(?4)) <> ?4, item.sort_title, item.id
     limit ?3"
);

/// Only books of a series, in its order. ?4 is a number, or null for all.
pub const BY_VOLUME: &str = concat!(
    "select ",
    item_columns!(),
    " from item_search cross join item on item.id = item_search.rowid
         cross join item_series on item_id = item.id and (?4 is null or number = ?4)
     where item_search match ?1 and (?2 is null or item.library_id = ?2)
     order by series_id, number, item.sort_title, item.id
     limit ?3"
);

/// The books that have the rarest of the words first.
pub const BY_RANK: &str = concat!(
    "select ",
    item_columns!(),
    " from item_search cross join item on item.id = item_search.rowid
     where item_search match ?1 and (?2 is null or item.library_id = ?2)
     order by not exists (select 1 from item_series where item_id = item.id and number = ?4),
         item_search.rank, item.id
     limit ?3"
);

/// Reads every name. There are a few thousand of them at most.
const PEOPLE: &str = "select id, library_id, name, books, role, photo from person
     where books > 0 and (?2 is null or library_id = ?2) and not exists (
         select 1 from json_each(?1) where instr(' ' || person.key || ' ', value) = 0)
     order by books desc, sort_name, id limit ?3";

const SERIES: &str = "select id, library_id, name, books from series
     where books > 0 and (?2 is null or library_id = ?2) and not exists (
         select 1 from json_each(?1) where instr(' ' || series.key || ' ', value) = 0)
     order by books desc, sort_name, id limit ?3";

#[derive(Serialize)]
pub struct Found {
    /// False when nothing has all the words: these are the closest results.
    exact: bool,
    books: Vec<Item>,
    people: Vec<Person>,
    series: Vec<Series>,
}

#[derive(Deserialize)]
pub struct Search {
    #[serde(default)]
    q: String,
    library: Option<i64>,
    limit: Option<u32>,
}

pub async fn search(State(db): State<Db>, Query(search): Query<Search>) -> Result<Json<Found>> {
    db.read(move |connection| find(connection, &search)).await.map(Json)
}

fn find(connection: &Connection, search: &Search) -> Result<Found> {
    let typed: String = search.q.chars().take(MAX_TYPED).collect();
    let mut looked = Looked {
        connection,
        words: split(&typed),
        start: sort_key(&typed),
        library: search.library,
        limit: search.limit.unwrap_or(20).clamp(1, MAX_FOUND) as usize,
    };
    if looked.words.is_empty() {
        return Ok(Found { exact: true, books: vec![], people: vec![], series: vec![] });
    }
    let mut found = looked.all()?;
    // The name of a person or of a series is in the words of its books, so
    // without a book nothing was found.
    if !found.books.is_empty() {
        return Ok(found);
    }
    if looked.correct()? {
        found = looked.all()?;
    }
    if found.books.is_empty() {
        found.books = looked.closest()?;
    }
    Ok(Found { exact: false, ..found })
}

/// The words of a text, as the index holds them. A number such as "2.5" is one
/// word.
fn split(typed: &str) -> Vec<String> {
    let mut words = Vec::new();
    for part in fold(typed).split_whitespace() {
        let part = part.trim_matches(|c: char| !c.is_alphanumeric());
        if number(part).is_some() {
            words.push(part.to_owned());
        } else {
            let pieces = part.split(|c: char| !c.is_alphanumeric());
            words.extend(pieces.filter(|word| !word.is_empty()).map(str::to_owned));
        }
    }
    words.truncate(MAX_WORDS);
    words
}

/// What a word says if it may be the number of a volume.
fn number(word: &str) -> Option<f64> {
    let is_number = word.len() <= MAX_NUMBER
        && word.starts_with(|c: char| c.is_ascii_digit())
        && word.chars().all(|c| c.is_ascii_digit() || matches!(c, '.' | ','));
    if is_number { word.replace(',', ".").parse().ok() } else { None }
}

/// What is looked for, and where.
struct Looked<'a> {
    connection: &'a Connection,
    words: Vec<String>,
    /// How a title that starts with the typed text sorts.
    start: String,
    library: Option<i64>,
    limit: usize,
}

impl Looked<'_> {
    /// What has every word.
    fn all(&self) -> Result<Found> {
        let mut books = Vec::new();
        let all = self.expression(|_| true, " AND ");
        if let Some((place, number)) = self.volume() {
            let others = self.expression(|other| other != place, " AND ");
            self.add(&mut books, BY_VOLUME, &others, Some(number))?;
        }
        self.add(&mut books, BY_TITLE, &format!("{{title}} : ({all})"), &self.start)?;
        self.add(&mut books, BY_TITLE, &format!("{{title authors}} : ({all})"), &self.start)?;
        // The other books of a series whose name was typed, volume 1 first.
        let with_series = format!("{{title authors series}} : ({all})");
        self.add(&mut books, BY_VOLUME, &with_series, None::<f64>)?;
        self.add(&mut books, BY_TITLE, &all, &self.start)?;

        let mut series = self.series(None)?;
        if let (true, Some((place, _))) = (series.is_empty(), self.volume()) {
            series = self.series(Some(place))?;
        }
        let mut people = self.connection.prepare_cached(PEOPLE)?;
        let people = people
            .query_map(params![self.names(None)?, self.library, self.limit as i64], Person::read)?
            .collect::<rusqlite::Result<_>>()?;
        Ok(Found { exact: true, books, people, series })
    }

    /// The books that have some of the words, when none has all of them. Short
    /// words only count when there is nothing else.
    fn closest(&self) -> Result<Vec<Item>> {
        let mut books = Vec::new();
        let volume = self.volume();
        let is_word = |place: usize| volume.is_none_or(|(number, _)| number != place);
        let is_long = |place: usize| self.words[place].chars().count() > SHORT;
        let has_long = (0..self.words.len()).any(|place| is_word(place) && is_long(place));
        let words =
            self.expression(|place| is_word(place) && (is_long(place) || !has_long), " OR ");
        self.add(&mut books, BY_RANK, &words, volume.map(|(_, number)| number))?;
        Ok(books)
    }

    /// Fills `books` with what a query finds, without those already there.
    fn add(
        &self,
        books: &mut Vec<Item>,
        sql: &str,
        expression: &str,
        order: impl rusqlite::ToSql,
    ) -> Result<()> {
        if books.len() >= self.limit {
            return Ok(());
        }
        let mut statement = self.connection.prepare_cached(sql)?;
        let limit = (self.limit + books.len()) as i64;
        let mut rows = statement.query(params![expression, self.library, limit, order])?;
        while let Some(row) = rows.next()? {
            let item = Item::read(row)?;
            if books.len() < self.limit && books.iter().all(|book| book.id != item.id) {
                books.push(item);
            }
        }
        Ok(())
    }

    fn series(&self, without: Option<usize>) -> Result<Vec<Series>> {
        let mut statement = self.connection.prepare_cached(SERIES)?;
        let rows = statement
            .query_map(params![self.names(without)?, self.library, self.limit as i64], |row| {
                Series::read(self.connection, row)
            })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The place among the words of the number of a volume. A number typed alone
    /// is not one: it would find a book of every series.
    fn volume(&self) -> Option<(usize, f64)> {
        let numbers = self.words.iter().enumerate().rev();
        let mut numbers = numbers.filter_map(|(place, word)| Some((place, number(word)?)));
        numbers.next().filter(|_| self.words.len() > 1)
    }

    /// The words in the language of FTS5.
    fn expression(&self, wanted: impl Fn(usize) -> bool, link: &str) -> String {
        let places = (0..self.words.len()).filter(|place| wanted(*place));
        places.map(|place| self.quoted(place)).collect::<Vec<_>>().join(link)
    }

    /// Between quotes, a word is never a command. The last one may not be
    /// finished.
    fn quoted(&self, place: usize) -> String {
        let end = if place + 1 == self.words.len() { "*" } else { "" };
        format!("\"{}\"{end}", self.words[place])
    }

    /// The words as they are inside " a name ", in JSON.
    fn names(&self, without: Option<usize>) -> Result<String> {
        let words = self.words.iter().enumerate().filter(|(place, _)| Some(*place) != without);
        let words = words.map(|(place, word)| {
            let end = if place + 1 == self.words.len() { "" } else { " " };
            format!(" {}{end}", word.replace(['.', ','], " "))
        });
        Ok(serde_json::to_string(&words.collect::<Vec<_>>())?)
    }

    /// Replaces each word that nothing has by the closest one that exists.
    /// Returns whether it changed something.
    fn correct(&mut self) -> Result<bool> {
        // In the memory of this connection: the database is not changed.
        self.connection.execute_batch(
            "create virtual table if not exists temp.search_term
             using fts5vocab (main, item_search, row)",
        )?;
        let mut changed = false;
        for place in 0..self.words.len() {
            let word = &self.words[place];
            // Another number is another book, not a mistake.
            if number(word).is_some() {
                continue;
            }
            let known: bool = self
                .connection
                .prepare_cached(
                    "select exists (select 1 from item_search where item_search match ?1)",
                )?
                .query_row([self.quoted(place)], |row| row.get(0))?;
            if !known && let Some(closest) = closest_term(self.connection, word)? {
                self.words[place] = closest;
                changed = true;
            }
        }
        Ok(changed)
    }
}

/// Only among the words with the same first letter: reading them all takes ten
/// times longer, and few mistakes are there.
fn closest_term(connection: &Connection, word: &str) -> Result<Option<String>> {
    let word: Vec<char> = word.chars().collect();
    if word.len() <= SHORT {
        return Ok(None);
    }
    let allowed = if word.len() < 8 { 1 } else { 2 };
    let first = word[0].to_string();
    let mut statement = connection
        .prepare_cached("select term, doc from temp.search_term where term >= ?1 order by term")?;
    let mut rows = statement.query([&first])?;
    let mut best: Option<(usize, i64, String)> = None;
    let mut term = Vec::new();
    while let Some(row) = rows.next()? {
        let text = row.get_ref(0)?.as_str().map_err(rusqlite::Error::from)?;
        if !text.starts_with(&first) {
            break;
        }
        term.clear();
        term.extend(text.chars());
        if term.len().abs_diff(word.len()) > allowed {
            continue;
        }
        let mistakes = mistakes(&word, &term);
        let books: i64 = row.get(1)?;
        let better = best.as_ref().is_none_or(|(least, most, _)| {
            mistakes < *least || (mistakes == *least && books > *most)
        });
        if mistakes <= allowed && better {
            best = Some((mistakes, books, text.to_owned()));
        }
    }
    Ok(best.map(|(_, _, term)| term))
}

/// Letters to add, to remove, to replace, or to swap with the next one, to go
/// from one word to the other.
fn mistakes(from: &[char], to: &[char]) -> usize {
    let mut before = vec![0; to.len() + 1];
    let mut above: Vec<usize> = (0..=to.len()).collect();
    let mut row = above.clone();
    for (i, a) in from.iter().enumerate() {
        row[0] = i + 1;
        for (j, b) in to.iter().enumerate() {
            row[j + 1] = (above[j] + usize::from(a != b)).min(above[j + 1] + 1).min(row[j] + 1);
            if i > 0 && j > 0 && *a == to[j - 1] && from[i - 1] == *b {
                row[j + 1] = row[j + 1].min(before[j - 1] + 1);
            }
        }
        std::mem::swap(&mut before, &mut above);
        std::mem::swap(&mut above, &mut row);
    }
    above[to.len()]
}
