//! Libraries and the items they hold.

use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;

use crate::{Error, Result};

/// The longest page a client may ask for. Nothing returns a whole library.
pub const MAX_PAGE: u32 = 200;

/// Continues after the last row already seen instead of counting rows to skip,
/// so the last page costs the same as the first one.
pub const PAGE_SQL: &str = "select id, title, sort_title, author, duration_ms, size
     from item
     where library_id = ?1 and (sort_title, id) > (?2, ?3)
     order by sort_title, id
     limit ?4";

#[derive(Debug, Serialize)]
pub struct Library {
    pub id: i64,
    pub name: String,
    pub items: i64,
}

#[derive(Debug, Serialize)]
pub struct Item {
    pub id: i64,
    pub title: String,
    pub author: String,
    pub duration_ms: i64,
    pub size: i64,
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
    after: Option<&str>,
    limit: u32,
) -> Result<Page> {
    let known = connection
        .prepare_cached("select 1 from library where id = ?1")?
        .query_row([library], |_| Ok(()))
        .optional()?;
    known.ok_or(Error::NotFound)?;

    let (after_id, after_title) = match after {
        Some(cursor) => parse_cursor(cursor).ok_or(Error::BadRequest("invalid cursor"))?,
        None => (i64::MIN, ""),
    };
    let limit = limit.clamp(1, MAX_PAGE) as usize;

    let mut items = Vec::with_capacity(limit);
    let mut last = None;
    let mut statement = connection.prepare_cached(PAGE_SQL)?;
    // One more row than asked for tells whether there is a next page.
    let mut rows = statement.query(params![library, after_title, after_id, limit as i64 + 1])?;
    while let Some(row) = rows.next()? {
        if items.len() == limit {
            return Ok(Page { items, next: last });
        }
        let id = row.get(0)?;
        if items.len() + 1 == limit {
            last =
                Some(format!("{id}:{}", row.get_ref(2)?.as_str().map_err(rusqlite::Error::from)?));
        }
        items.push(Item {
            id,
            title: row.get(1)?,
            author: row.get(3)?,
            duration_ms: row.get(4)?,
            size: row.get(5)?,
        });
    }
    Ok(Page { items, next: None })
}

fn parse_cursor(cursor: &str) -> Option<(i64, &str)> {
    let (id, title) = cursor.split_once(':')?;
    Some((id.parse().ok()?, title))
}
