//! Series, authors and narrators: lists of names, and the books of each one.

use axum::{
    Json,
    extract::{Path, Query, State},
};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::Serialize;

use super::Part;
use crate::{
    Error, Result,
    catalog::{
        BAD_CURSOR, Item, Page, check_exists, check_library, first_key, item_columns, page_size,
        split_cursor,
    },
    db::Db,
};

/// Covers shown for a series.
const COVERS: i64 = 3;

/// The names that no book has any more stay until `metadata::clean`.
pub const SERIES: &str = "select id, library_id, name, books, sort_name from series
     where library_id = ?1 and (sort_name, id) > (?2, ?3) and books > 0
     order by sort_name, id limit ?4";

pub const PEOPLE: &str = "select id, library_id, name, books, role, photo, sort_name from person
     where library_id = ?1 and role = ?5 and (sort_name, id) > (?2, ?3) and books > 0
     order by sort_name, id limit ?4";

pub const FIRST_COVERS: &str = "select item.id, item.cover, item.color
     from item_series cross join item on item.id = item_id
     where series_id = ?1 order by number, item_series.sort_title, item_id limit ?2";

pub const BOOKS_OF_SERIES: &str = concat!(
    "select ",
    item_columns!(),
    ", label, number, item_series.sort_title
     from item_series cross join item on item.id = item_id
     where series_id = ?1 and (number, item_series.sort_title, item_id) > (?2, ?3, ?4)
     order by number, item_series.sort_title, item_id limit ?5"
);

pub const BOOKS_OF_PERSON: &str = concat!(
    "select ",
    item_columns!(),
    ", item_person.sort_title
     from item_person cross join item on item.id = item_id
     where person_id = ?1 and (item_person.sort_title, item_id) > (?2, ?3)
     order by item_person.sort_title, item_id limit ?4"
);

#[derive(Serialize)]
pub struct Series {
    pub id: i64,
    pub library_id: i64,
    pub name: String,
    pub books: i64,
    /// Those of its first books.
    pub covers: Vec<Cover>,
}

/// What is needed to draw the cover of a book, or a place of its colour.
#[derive(Serialize)]
pub struct Cover {
    pub id: i64,
    pub cover: i64,
    pub color: String,
}

impl Series {
    /// Reads "id, library_id, name, books".
    pub fn read(connection: &Connection, row: &Row) -> rusqlite::Result<Self> {
        let id = row.get(0)?;
        let covers = connection
            .prepare_cached(FIRST_COVERS)?
            .query_map([id, COVERS], |row| {
                Ok(Cover { id: row.get(0)?, cover: row.get(1)?, color: row.get(2)? })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(Self { id, library_id: row.get(1)?, name: row.get(2)?, books: row.get(3)?, covers })
    }
}

#[derive(Serialize)]
pub struct Person {
    pub id: i64,
    pub library_id: i64,
    pub name: String,
    pub books: i64,
    /// "author" or "narrator". Someone who does both has two pages.
    pub role: String,
    /// Changes with the picture. 0 without a photo.
    pub photo: i64,
}

impl Person {
    /// Reads "id, library_id, name, books, role, photo".
    pub fn read(row: &Row) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get(0)?,
            library_id: row.get(1)?,
            name: row.get(2)?,
            books: row.get(3)?,
            role: row.get(4)?,
            photo: row.get(5)?,
        })
    }
}

/// A book with its place in a series.
#[derive(Serialize)]
pub struct Volume {
    #[serde(flatten)]
    pub item: Item,
    /// As the book writes it, such as "2.5". Empty without a number.
    pub number: String,
}

impl Volume {
    /// Reads `item_columns!()`, then the label.
    pub fn read(row: &Row) -> rusqlite::Result<Self> {
        Ok(Self { item: Item::read(row)?, number: row.get(Item::COLUMNS)? })
    }
}

/// Writes the `id:key` where a page ends. The key is in the column `at`.
fn cursor(at: usize) -> impl Fn(&Row) -> rusqlite::Result<String> {
    move |row| Ok(format!("{}:{}", row.get::<_, i64>(0)?, row.get_ref(at)?.as_str()?))
}

/// Where a page of a list in alphabetical order starts.
fn start(part: &Part) -> Result<(i64, String)> {
    match &part.after {
        Some(cursor) => split_cursor(cursor).map(|(id, key)| (id, key.to_owned())),
        None => Ok((i64::MIN, first_key(part.from.as_deref()))),
    }
}

pub async fn all_series(
    State(db): State<Db>,
    Path(library): Path<i64>,
    Query(part): Query<Part>,
) -> Result<Json<Page<Series>>> {
    db.read(move |connection| {
        check_library(connection, library)?;
        let (id, key) = start(&part)?;
        let limit = page_size(part.limit);
        let mut statement = connection.prepare_cached(SERIES)?;
        let rows = statement.query(params![library, key, id, limit as i64 + 1])?;
        Page::read(rows, limit, |row| Series::read(connection, row), cursor(4))
    })
    .await
    .map(Json)
}

pub async fn authors(
    State(db): State<Db>,
    Path(library): Path<i64>,
    Query(part): Query<Part>,
) -> Result<Json<Page<Person>>> {
    people(db, library, "author", part).await
}

pub async fn narrators(
    State(db): State<Db>,
    Path(library): Path<i64>,
    Query(part): Query<Part>,
) -> Result<Json<Page<Person>>> {
    people(db, library, "narrator", part).await
}

async fn people(
    db: Db,
    library: i64,
    role: &'static str,
    part: Part,
) -> Result<Json<Page<Person>>> {
    db.read(move |connection| {
        check_library(connection, library)?;
        let (id, key) = start(&part)?;
        let limit = page_size(part.limit);
        let mut statement = connection.prepare_cached(PEOPLE)?;
        let rows = statement.query(params![library, key, id, limit as i64 + 1, role])?;
        Page::read(rows, limit, Person::read, cursor(6))
    })
    .await
    .map(Json)
}

pub async fn one_series(State(db): State<Db>, Path(id): Path<i64>) -> Result<Json<Series>> {
    db.read(move |connection| {
        connection
            .prepare_cached("select id, library_id, name, books from series where id = ?1")?
            .query_row([id], |row| Series::read(connection, row))
            .optional()?
            .ok_or(Error::NotFound)
    })
    .await
    .map(Json)
}

pub async fn one_person(State(db): State<Db>, Path(id): Path<i64>) -> Result<Json<Person>> {
    db.read(move |connection| {
        connection
            .prepare_cached(
                "select id, library_id, name, books, role, photo from person where id = ?1",
            )?
            .query_row([id], Person::read)
            .optional()?
            .ok_or(Error::NotFound)
    })
    .await
    .map(Json)
}

pub async fn books_of_series(
    State(db): State<Db>,
    Path(id): Path<i64>,
    Query(part): Query<Part>,
) -> Result<Json<Page<Volume>>> {
    db.read(move |connection| {
        check_exists(connection, "select 1 from series where id = ?1", id)?;
        // The number comes first in the order, so it is in the cursor too.
        let (item, number, title) = match &part.after {
            Some(cursor) => {
                let (item, key) = split_cursor(cursor)?;
                let (number, title) = split_number(key).ok_or(BAD_CURSOR)?;
                (item, number, title)
            }
            None => (i64::MIN, f64::MIN, ""),
        };
        let limit = page_size(part.limit);
        let mut statement = connection.prepare_cached(BOOKS_OF_SERIES)?;
        let rows = statement.query(params![id, number, title, item, limit as i64 + 1])?;
        Page::read(rows, limit, Volume::read, |row| {
            let number: f64 = row.get(Item::COLUMNS + 1)?;
            let title = row.get_ref(Item::COLUMNS + 2)?.as_str()?;
            Ok(format!("{}:{number}:{title}", row.get::<_, i64>(0)?))
        })
    })
    .await
    .map(Json)
}

fn split_number(key: &str) -> Option<(f64, &str)> {
    let (number, title) = key.split_once(':')?;
    // SQLite has no NaN: it would be a null, which is after nothing.
    Some((number.parse().ok().filter(|number: &f64| !number.is_nan())?, title))
}

pub async fn books_of_person(
    State(db): State<Db>,
    Path(id): Path<i64>,
    Query(part): Query<Part>,
) -> Result<Json<Page>> {
    db.read(move |connection| {
        check_exists(connection, "select 1 from person where id = ?1", id)?;
        let (item, title) = start(&part)?;
        let limit = page_size(part.limit);
        let mut statement = connection.prepare_cached(BOOKS_OF_PERSON)?;
        let rows = statement.query(params![id, title, item, limit as i64 + 1])?;
        Page::read(rows, limit, Item::read, cursor(Item::COLUMNS))
    })
    .await
    .map(Json)
}
