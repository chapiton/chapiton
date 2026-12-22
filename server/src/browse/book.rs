//! The page of a book, and what an administrator corrects in it.

use std::collections::HashSet;

use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use rusqlite::{Connection, OptionalExtension, Row, Transaction, params};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::names::Volume;
use crate::{
    Error, Result,
    accounts::{Role, User},
    app::{App, now_ms},
    catalog::{Item, item_columns},
    db::Db,
    metadata::{self, Metadata},
};

/// Of the corrections, or of all the chapters of a book.
pub const MAX_BODY: usize = 512 * 1024;

const MAX_CHAPTERS: usize = 2000;
const MAX_CHAPTER_TITLE: usize = 200;
/// Names in one field, such as the authors.
const MAX_NAMES: usize = 100;

/// The volume that comes just before a place in a series, and the one just
/// after it.
pub const BEFORE: &str = concat!(
    "select ",
    item_columns!(),
    ", label from item_series cross join item on item.id = item_id
     where series_id = ?1 and (number, item_series.sort_title, item_id) < (?2, ?3, ?4)
     order by number desc, item_series.sort_title desc, item_id desc limit 1"
);
pub const AFTER: &str = concat!(
    "select ",
    item_columns!(),
    ", label from item_series cross join item on item.id = item_id
     where series_id = ?1 and (number, item_series.sort_title, item_id) > (?2, ?3, ?4)
     order by number, item_series.sort_title, item_id limit 1"
);

#[derive(Serialize)]
pub struct Book {
    #[serde(flatten)]
    item: Item,
    library_id: i64,
    authors: Vec<Name>,
    narrators: Vec<Name>,
    series: Vec<Place>,
    description: String,
    publisher: String,
    year: Option<i32>,
    language: String,
    genres: Vec<String>,
    asin: Option<String>,
    isbn: Option<String>,
    chapters: Vec<Chapter>,
    /// How many audio files it is made of.
    files: i64,
    /// That of the first file. Absent when no file is known.
    format: Option<Format>,
    added_at: i64,
    updated_at: i64,
    missing_at: Option<i64>,
    #[serde(flatten)]
    private: Option<Private>,
}

/// An author or a narrator, to link to their page.
#[derive(Serialize)]
struct Name {
    id: i64,
    name: String,
}

/// Where the book is in a series.
#[derive(Serialize)]
struct Place {
    id: i64,
    name: String,
    /// As the book writes it, such as "2.5". Empty without a number.
    number: String,
    before: Option<Volume>,
    after: Option<Volume>,
}

/// It ends where the next one starts, and the last one with the book.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Chapter {
    start_ms: i64,
    title: String,
}

#[derive(Serialize)]
struct Format {
    mime: String,
    codec: String,
    bitrate: i64,
}

/// What only an administrator sees.
#[derive(Serialize)]
struct Private {
    path: String,
    /// The fields corrected by hand, which a scan leaves alone.
    edited: Vec<String>,
}

fn read(connection: &Connection, id: i64, role: Role) -> Result<Book> {
    let Metadata { description, publisher, year, language, genres, asin, isbn, .. } =
        metadata::read(connection, id)?;
    let sql = concat!(
        "select ",
        item_columns!(),
        ", library_id, added_at, updated_at, missing_at,
             (select count(*) from file where item_id = item.id)
         from item where id = ?1"
    );
    let book = connection.prepare_cached(sql)?.query_row([id], |row| {
        const NEXT: usize = Item::COLUMNS;
        Ok(Book {
            item: Item::read(row)?,
            library_id: row.get(NEXT)?,
            authors: Vec::new(),
            narrators: Vec::new(),
            series: Vec::new(),
            description,
            publisher,
            year,
            language,
            genres,
            asin,
            isbn,
            chapters: Vec::new(),
            files: row.get(NEXT + 4)?,
            format: None,
            added_at: row.get(NEXT + 1)?,
            updated_at: row.get(NEXT + 2)?,
            missing_at: row.get(NEXT + 3)?,
            private: None,
        })
    })?;
    Ok(Book {
        authors: people(connection, id, "author")?,
        narrators: people(connection, id, "narrator")?,
        series: places(connection, id)?,
        chapters: chapters(connection, id)?,
        format: format(connection, id)?,
        private: match role {
            Role::Admin => Some(private(connection, id)?),
            Role::Listener => None,
        },
        ..book
    })
}

fn people(connection: &Connection, item: i64, role: &str) -> Result<Vec<Name>> {
    let mut statement = connection.prepare_cached(
        "select id, name from item_person join person on id = person_id
         where item_id = ?1 and role = ?2 order by position",
    )?;
    let rows = statement
        .query_map(params![item, role], |row| Ok(Name { id: row.get(0)?, name: row.get(1)? }))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn places(connection: &Connection, item: i64) -> Result<Vec<Place>> {
    let beside = |sql: &str, row: &Row| {
        let place = params![row.get::<_, i64>(0)?, row.get::<_, f64>(3)?, row.get_ref(4)?, item];
        connection.prepare_cached(sql)?.query_row(place, Volume::read).optional()
    };
    let mut statement = connection.prepare_cached(
        "select id, name, label, number, sort_title
         from item_series join series on id = series_id where item_id = ?1 order by id",
    )?;
    let rows = statement.query_map([item], |row| {
        Ok(Place {
            id: row.get(0)?,
            name: row.get(1)?,
            number: row.get(2)?,
            before: beside(BEFORE, row)?,
            after: beside(AFTER, row)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn chapters(connection: &Connection, item: i64) -> Result<Vec<Chapter>> {
    let mut statement = connection.prepare_cached(
        "select start_ms, title from chapter where item_id = ?1 order by start_ms",
    )?;
    let rows = statement
        .query_map([item], |row| Ok(Chapter { start_ms: row.get(0)?, title: row.get(1)? }))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn format(connection: &Connection, item: i64) -> Result<Option<Format>> {
    let first = connection
        .prepare_cached(
            "select mime, codec, bitrate from file where item_id = ?1 order by position limit 1",
        )?
        .query_row([item], |row| {
            Ok(Format { mime: row.get(0)?, codec: row.get(1)?, bitrate: row.get(2)? })
        })
        .optional()?;
    Ok(first)
}

fn private(connection: &Connection, item: i64) -> Result<Private> {
    // The folder may have been taken off the library since.
    let path = connection
        .prepare_cached(
            "select coalesce((select path || '/' from library_folder where id = folder_id), '')
                 || path from item where id = ?1",
        )?
        .query_row([item], |row| row.get(0))?;
    let mut edited: Vec<_> = metadata::edited(connection, item)?.into_iter().collect();
    edited.sort_unstable();
    Ok(Private { path, edited })
}

pub async fn show(State(db): State<Db>, user: User, Path(id): Path<i64>) -> Result<Json<Book>> {
    db.read(move |connection| {
        // One view of the book, even if a scan writes it at the same time.
        let view = connection.unchecked_transaction()?;
        read(&view, id, user.role)
    })
    .await
    .map(Json)
}

/// In characters, for each text of a field. A field without a length of its own
/// holds titles or names.
fn longest(field: &str) -> usize {
    match field {
        "description" => 20_000,
        "language" | "asin" | "isbn" => 40,
        _ => 300,
    }
}

fn is_reasonable(value: &Value, longest: usize) -> bool {
    match value {
        Value::String(text) => text.chars().count() <= longest,
        // Only the year.
        Value::Number(number) => number.as_i64().is_some_and(|year| year.abs() < 10_000),
        Value::Array(values) => {
            values.len() <= MAX_NAMES && values.iter().all(|value| is_reasonable(value, longest))
        }
        Value::Object(fields) => fields.values().all(|value| is_reasonable(value, longest)),
        Value::Null | Value::Bool(_) => true,
    }
}

pub async fn edit(
    State(app): State<App>,
    user: User,
    Path(id): Path<i64>,
    Json(changes): Json<Map<String, Value>>,
) -> Result<Json<Book>> {
    if !changes.iter().all(|(field, value)| is_reasonable(value, longest(field))) {
        return Err(Error::BadRequest("a field is too long or out of range"));
    }
    app.db
        .write(move |t| {
            metadata::edit(t, id, changes)?;
            metadata::clean(t)?;
            read(t, id, user.role)
        })
        .await
        .map(Json)
}

pub async fn set_chapters(
    State(db): State<Db>,
    Path(id): Path<i64>,
    Json(mut chapters): Json<Vec<Chapter>>,
) -> Result<StatusCode> {
    if chapters.len() > MAX_CHAPTERS {
        return Err(Error::BadRequest("a book has at most 2000 chapters"));
    }
    if chapters.iter().any(|chapter| chapter.title.chars().count() > MAX_CHAPTER_TITLE) {
        return Err(Error::BadRequest("the title of a chapter has at most 200 characters"));
    }
    chapters.sort_unstable_by_key(|chapter| chapter.start_ms);
    if chapters.first().is_none_or(|first| first.start_ms != 0) {
        return Err(Error::BadRequest("the first chapter starts at 0"));
    }
    if chapters.windows(2).any(|pair| pair[0].start_ms == pair[1].start_ms) {
        return Err(Error::BadRequest("two chapters start at the same time"));
    }
    db.write(move |t| {
        let duration: i64 = t
            .query_row("select duration_ms from item where id = ?1", [id], |row| row.get(0))
            .optional()?
            .ok_or(Error::NotFound)?;
        if chapters.last().is_some_and(|last| last.start_ms > 0 && last.start_ms >= duration) {
            return Err(Error::BadRequest("a chapter starts after the end of the book"));
        }
        t.execute("delete from chapter where item_id = ?1", [id])?;
        let mut insert = t.prepare_cached("insert into chapter values (?1, ?2, ?3)")?;
        for chapter in &chapters {
            insert.execute(params![id, chapter.start_ms, chapter.title.trim()])?;
        }
        t.execute("update item set updated_at = ?2 where id = ?1", [id, now_ms()])?;
        remember(t, id, |edited| edited.insert("chapters".to_owned()))
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Gives the chapters back to the scan. Those of now stay until it has read the
/// files again.
pub async fn forget_chapters(State(db): State<Db>, Path(id): Path<i64>) -> Result<StatusCode> {
    db.write(move |t| {
        if t.execute("update item set fingerprint = null where id = ?1", [id])? == 0 {
            return Err(Error::NotFound);
        }
        remember(t, id, |edited| edited.remove("chapters"))
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

fn remember(
    t: &Transaction,
    item: i64,
    change: impl FnOnce(&mut HashSet<String>) -> bool,
) -> Result<()> {
    let mut edited = metadata::edited(t, item)?;
    if change(&mut edited) {
        metadata::set_edited(t, item, &edited)?;
    }
    Ok(())
}

#[derive(Deserialize)]
pub struct Removal {
    /// The person who asks knows that others lose their place in the book.
    #[serde(default)]
    lose_positions: bool,
}

pub async fn remove(
    State(db): State<Db>,
    Path(id): Path<i64>,
    Query(removal): Query<Removal>,
) -> Result<StatusCode> {
    db.write(move |t| {
        let (missing, listened): (bool, bool) = t
            .query_row(
                "select missing_at is not null,
                     exists (select 1 from progress where item_id = item.id)
                 from item where id = ?1",
                [id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?
            .ok_or(Error::NotFound)?;
        if !missing {
            return Err(Error::Conflict("the files of this book are still there"));
        }
        if listened && !removal.lose_positions {
            return Err(Error::Conflict("people have a position in this book"));
        }
        t.execute("delete from item where id = ?1", [id])?;
        metadata::clean(t)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}
