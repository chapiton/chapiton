//! Libraries and the items they hold.

use rusqlite::{
    Connection, OptionalExtension, Row, params,
    types::{Value, ValueRef},
};
use serde::{Deserialize, Serialize};

use crate::{Error, Result};

/// The longest page a client may ask for. Nothing returns a whole library.
pub const MAX_PAGE: u32 = 200;

/// What `Item::read` expects at the start of a row. A list may select more
/// columns after these: the first one is number `Item::COLUMNS`.
macro_rules! item_columns {
    () => {
        "item.id, item.title, item.subtitle, item.author, item.duration_ms, item.size,
         item.cover, item.color, item.missing_at is not null"
    };
}
#[allow(unused_imports)]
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

    /// Where a list starts: before every row.
    const fn start(self) -> (Value, i64) {
        match self {
            Self::Title => (Value::Text(String::new()), i64::MIN),
            Self::Added => (Value::Integer(i64::MAX), i64::MAX),
        }
    }

    /// Reads back the `id:key` that ended the page before.
    fn parse(self, cursor: &str) -> Option<(Value, i64)> {
        let (id, key) = cursor.split_once(':')?;
        let key = match self {
            Self::Title => Value::Text(key.to_owned()),
            Self::Added => Value::Integer(key.parse().ok()?),
        };
        Some((key, id.parse().ok()?))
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

#[derive(Debug, Serialize)]
pub struct Page {
    pub items: Vec<Item>,
    /// Pass it back as `after` to get the next page. Absent on the last one.
    pub next: Option<String>,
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
    after: Option<&str>,
    limit: u32,
) -> Result<Page> {
    let known = connection
        .prepare_cached("select 1 from library where id = ?1")?
        .query_row([library], |_| Ok(()))
        .optional()?;
    known.ok_or(Error::NotFound)?;

    let (key, id) = match after {
        Some(cursor) => sort.parse(cursor).ok_or(Error::BadRequest("invalid cursor"))?,
        None => sort.start(),
    };
    let limit = limit.clamp(1, MAX_PAGE) as usize;

    let mut items = Vec::with_capacity(limit);
    let mut last = None;
    let mut statement = connection.prepare_cached(sort.sql())?;
    // One more row than asked for tells whether there is a next page.
    let mut rows = statement.query(params![library, key, id, limit as i64 + 1])?;
    while let Some(row) = rows.next()? {
        if items.len() == limit {
            return Ok(Page { items, next: last });
        }
        let item = Item::read(row)?;
        if items.len() + 1 == limit {
            last = Some(match row.get_ref(Item::COLUMNS)? {
                ValueRef::Integer(key) => format!("{}:{key}", item.id),
                key => format!("{}:{}", item.id, key.as_str().map_err(rusqlite::Error::from)?),
            });
        }
        items.push(item);
    }
    Ok(Page { items, next: None })
}
