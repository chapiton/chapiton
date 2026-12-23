//! Libraries and the items they hold.

use std::{ffi::OsStr, path::Path};

use rusqlite::{
    Connection, OptionalExtension, Row, Rows, params,
    types::{Value, ValueRef},
};
use serde::{Deserialize, Serialize};

use crate::{Error, Result, text};

/// The longest page a client may ask for. Nothing returns a whole library.
pub const MAX_PAGE: u32 = 200;
/// Of a letter to start from. The rest of it is not read.
const MAX_FROM: usize = 32;

/// The files that make a book, and what a browser calls them. Nothing else is
/// ever sent from the folder of a library.
const AUDIO: [(&str, &str); 12] = [
    ("mp3", "audio/mpeg"),
    ("m4b", "audio/mp4"),
    ("m4a", "audio/mp4"),
    ("mp4", "audio/mp4"),
    ("aac", "audio/aac"),
    ("flac", "audio/flac"),
    ("ogg", "audio/ogg"),
    ("oga", "audio/ogg"),
    ("opus", "audio/ogg"),
    ("wav", "audio/wav"),
    ("aif", "audio/aiff"),
    ("aiff", "audio/aiff"),
];

/// `None` if it is not an audio file that can be played.
pub fn mime(name: &str) -> Option<&'static str> {
    let extension = extension(name);
    AUDIO.iter().find(|(known, _)| *known == extension).map(|(_, mime)| *mime)
}

pub fn extension(name: &str) -> String {
    let extension = Path::new(name).extension().and_then(OsStr::to_str);
    extension.unwrap_or_default().to_ascii_lowercase()
}

/// What `Item::read` expects at the start of a row. A list may select more
/// columns after these: the first one is number `Item::COLUMNS`.
macro_rules! item_columns {
    () => {
        "item.id, item.title, item.subtitle, item.author, item.duration_ms, item.size,
         item.cover, item.color, item.missing_at is not null"
    };
}
pub(crate) use item_columns;

/// The order of a list. Each one needs its own index.
#[derive(Debug, Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Sort {
    #[default]
    Title,
    /// The last added first.
    Added,
}

impl Sort {
    /// Continues after the last row already seen instead of counting rows to
    /// skip, so the last page costs the same as the first one.
    pub const fn sql(self) -> &'static str {
        match self {
            Self::Title => concat!(
                "select ",
                item_columns!(),
                ", sort_title from item
                 where library_id = ?1 and (sort_title, id) > (?2, ?3)
                 order by sort_title, id
                 limit ?4"
            ),
            Self::Added => concat!(
                "select ",
                item_columns!(),
                ", added_at from item
                 where library_id = ?1 and (added_at, id) < (?2, ?3)
                 order by added_at desc, id desc
                 limit ?4"
            ),
        }
    }

    /// Where a list starts: before every row, or before the first title that
    /// has this letter or a later one.
    fn start(self, from: Option<&str>) -> Result<(Value, i64)> {
        match (self, from) {
            (Self::Title, from) => Ok((Value::Text(first_key(from)), i64::MIN)),
            (Self::Added, None) => Ok((Value::Integer(i64::MAX), i64::MAX)),
            (Self::Added, Some(_)) => Err(Error::BadRequest("only titles start with a letter")),
        }
    }

    fn parse(self, cursor: &str) -> Result<(Value, i64)> {
        let (id, key) = split_cursor(cursor)?;
        let key = match self {
            Self::Title => Value::Text(key.to_owned()),
            Self::Added => Value::Integer(key.parse().map_err(|_| BAD_CURSOR)?),
        };
        Ok((key, id))
    }
}

#[derive(Debug, Serialize)]
pub struct Library {
    pub id: i64,
    pub name: String,
    pub items: i64,
}

/// A book as every list shows it.
#[derive(Debug, Serialize)]
pub struct Item {
    pub id: i64,
    pub title: String,
    pub subtitle: String,
    pub author: String,
    pub duration_ms: i64,
    pub size: i64,
    /// Changes with the picture. 0 without a cover.
    pub cover: i64,
    /// The main colour of the cover, as #rrggbb, or empty.
    pub color: String,
    /// Its files are gone. It cannot be played.
    pub missing: bool,
}

impl Item {
    pub const COLUMNS: usize = 9;

    /// Reads the row of a query that starts with `item_columns!()`.
    pub fn read(row: &Row) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get(0)?,
            title: row.get(1)?,
            subtitle: row.get(2)?,
            author: row.get(3)?,
            duration_ms: row.get(4)?,
            size: row.get(5)?,
            cover: row.get(6)?,
            color: row.get(7)?,
            missing: row.get(8)?,
        })
    }
}

/// A part of a list: of books, or of anything else that has a name.
#[derive(Debug, Serialize)]
pub struct Page<T = Item> {
    pub items: Vec<T>,
    /// Pass it back as `after` to get the next page. Absent on the last one.
    pub next: Option<String>,
}

impl<T> Page<T> {
    /// `rows` must hold one more row than the page: it tells whether there is a
    /// next one. `cursor` writes where the last row of the page is in the list.
    pub fn read(
        mut rows: Rows,
        limit: usize,
        read: impl Fn(&Row) -> rusqlite::Result<T>,
        cursor: impl Fn(&Row) -> rusqlite::Result<String>,
    ) -> Result<Self> {
        let mut items = Vec::with_capacity(limit);
        let mut last = None;
        while let Some(row) = rows.next()? {
            if items.len() == limit {
                return Ok(Self { items, next: last });
            }
            items.push(read(row)?);
            if items.len() == limit {
                last = Some(cursor(row)?);
            }
        }
        Ok(Self { items, next: None })
    }
}

/// How many rows a page has when the client asks for this many.
pub fn page_size(asked: Option<u32>) -> usize {
    asked.unwrap_or(50).clamp(1, MAX_PAGE) as usize
}

/// Where a list in alphabetical order starts, to jump to a letter.
pub fn first_key(from: Option<&str>) -> String {
    text::fold(&from.unwrap_or_default().chars().take(MAX_FROM).collect::<String>())
}

/// Reads back the `id:key` that ended the page before.
pub fn split_cursor(cursor: &str) -> Result<(i64, &str)> {
    let (id, key) = cursor.split_once(':').ok_or(BAD_CURSOR)?;
    Ok((id.parse().map_err(|_| BAD_CURSOR)?, key))
}

pub const BAD_CURSOR: Error = Error::BadRequest("invalid cursor");

/// Of a book, or of all those of a library.
#[derive(Deserialize)]
pub struct Removal {
    /// The person who asks knows that others lose their place in the books,
    /// what they listened to, their bookmarks, and these books in their lists.
    #[serde(default)]
    lose_positions: bool,
}

impl Removal {
    /// Refuses if somebody would lose something with the books whose `column`
    /// is `id`, and nobody said that it is known.
    pub fn check(&self, connection: &Connection, column: &'static str, id: i64) -> Result<()> {
        let sql = format!(
            "select 1 from item where {column} = ?1 and
                 (exists (select 1 from progress where item_id = item.id)
                     or exists (select 1 from listening where item_id = item.id)
                     or exists (select 1 from bookmark where item_id = item.id)
                     or exists (select 1 from list_item where item_id = item.id))"
        );
        if !self.lose_positions && connection.prepare(&sql)?.exists([id])? {
            return Err(Error::Conflict(
                "people would lose positions, listening history, bookmarks or books of their lists",
            ));
        }
        Ok(())
    }
}

pub fn libraries(connection: &Connection) -> Result<Vec<Library>> {
    let mut statement = connection.prepare_cached(
        "select id, name, (select count(*) from item where library_id = library.id)
         from library order by name, id",
    )?;
    let rows = statement.query_map([], |row| {
        Ok(Library { id: row.get(0)?, name: row.get(1)?, items: row.get(2)? })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn page(
    connection: &Connection,
    library: i64,
    sort: Sort,
    from: Option<&str>,
    after: Option<&str>,
    limit: usize,
) -> Result<Page> {
    check_library(connection, library)?;
    let (key, id) = match after {
        Some(cursor) => sort.parse(cursor)?,
        None => sort.start(from)?,
    };
    let mut statement = connection.prepare_cached(sort.sql())?;
    let rows = statement.query(params![library, key, id, limit as i64 + 1])?;
    Page::read(rows, limit, Item::read, |row| {
        let id: i64 = row.get(0)?;
        match row.get_ref(Item::COLUMNS)? {
            ValueRef::Integer(key) => Ok(format!("{id}:{key}")),
            key => Ok(format!("{id}:{}", key.as_str()?)),
        }
    })
}

/// The list of something that does not exist is an error, not an empty list.
/// `sql` selects one row if it does.
pub fn check_exists(connection: &Connection, sql: &str, id: i64) -> Result<()> {
    let found = connection.prepare_cached(sql)?.query_row([id], |_| Ok(())).optional()?;
    found.ok_or(Error::NotFound)
}

pub fn check_library(connection: &Connection, id: i64) -> Result<()> {
    check_exists(connection, "select 1 from library where id = ?1", id)
}
