//! The books that a person listens to, has finished, or can go on with.

use std::collections::HashSet;

use axum::{
    Json,
    extract::{Query, State},
};
use rusqlite::{Row, Rows};
use serde::{Deserialize, Serialize};

use super::progress::Progress;
use crate::{
    Error, Result,
    accounts::User,
    app::App,
    catalog::{Item, MAX_PAGE, item_columns},
};

#[derive(Serialize)]
pub struct Page<T> {
    items: Vec<T>,
    /// Pass it back as `after` to get the next page. Absent on the last one.
    next: Option<String>,
}

#[derive(Deserialize)]
pub struct PageQuery {
    after: Option<String>,
    limit: Option<u32>,
}

impl PageQuery {
    /// The numbers that order the list, from the last row already seen.
    pub fn after<const N: usize>(&self, start: [i64; N]) -> Result<[i64; N]> {
        let Some(after) = &self.after else { return Ok(start) };
        let numbers: Option<Vec<i64>> = after.split(':').map(|n| n.parse().ok()).collect();
        numbers.and_then(|n| n.try_into().ok()).ok_or(Error::BadRequest("invalid cursor"))
    }

    /// Stops reading when the page is full. `read` also gives the numbers that
    /// `after` needs to continue behind this row.
    pub fn page<T, const N: usize>(
        &self,
        mut rows: Rows,
        read: impl Fn(&Row) -> rusqlite::Result<(T, [i64; N])>,
    ) -> Result<Page<T>> {
        let limit = self.limit.unwrap_or(50).clamp(1, MAX_PAGE) as usize;
        let mut items = Vec::with_capacity(limit);
        let mut last = None;
        // One more row than asked for tells whether there is a next page.
        while let Some(row) = rows.next()? {
            if items.len() == limit {
                let next = last.map(|key: [i64; N]| key.map(|n| n.to_string()).join(":"));
                return Ok(Page { items, next });
            }
            let (item, key) = read(row)?;
            items.push(item);
            last = Some(key);
        }
        Ok(Page { items, next: None })
    }
}

/// A book, and where this person is in it.
#[derive(Serialize)]
pub struct Entry {
    #[serde(flatten)]
    item: Item,
    progress: Option<Progress>,
}

/// The first one is the book that "resume" plays.
pub const LISTENING: &str = concat!(
    "select ",
    item_columns!(),
    ", position_ms, listened_at, started_at, finished_at, listened_at
     from progress cross join item on item.id = item_id
     where user_id = ?1 and finished_at is null and hidden = 0
       and (listened_at, item_id) < (?2, ?3)
     order by listened_at desc, item_id desc"
);

pub const FINISHED: &str = concat!(
    "select ",
    item_columns!(),
    ", position_ms, listened_at, started_at, finished_at, finished_at
     from progress cross join item on item.id = item_id
     where user_id = ?1 and finished_at is not null and (finished_at, item_id) < (?2, ?3)
     order by finished_at desc, item_id desc"
);

/// For each series, starts from the volume finished last, and takes the first
/// one after it that is not finished. Nothing if that one is already started:
/// it is in the list of those, or the person gave the series up. The editions
/// of one volume have the same number and count as one, and a book without a
/// number (1e9) follows nothing.
pub const NEXT: &str = concat!(
    "select ",
    item_columns!(),
    ", done.finished_at, done.item_id, volume.series_id
     from progress done
     cross join item_series volume on volume.item_id = done.item_id
     cross join item on item.id = (
         select later.item_id from item_series later
         where later.series_id = volume.series_id
           and later.number > volume.number and later.number < 1e9
           and not exists (select 1 from item_series edition
               cross join progress on user_id = ?1 and progress.item_id = edition.item_id
               where edition.series_id = later.series_id and edition.number = later.number
                 and finished_at is not null)
         order by later.number, later.sort_title, later.item_id limit 1)
     cross join item_series following
         on following.item_id = item.id and following.series_id = volume.series_id
     where done.user_id = ?1 and done.finished_at is not null
       and (done.finished_at, done.item_id) <= (?2, ?3)
       and ((done.finished_at, done.item_id) < (?2, ?3) or volume.series_id < ?4)
       and not exists (select 1 from item_series other
           cross join progress later on later.user_id = ?1 and later.item_id = other.item_id
           where other.series_id = volume.series_id and later.finished_at is not null
             and (later.finished_at, later.item_id) > (done.finished_at, done.item_id))
       and not exists (select 1 from item_series edition
           cross join progress on user_id = ?1 and progress.item_id = edition.item_id
           where edition.series_id = following.series_id and edition.number = following.number
             and position_ms > 0)
     order by done.finished_at desc, done.item_id desc, volume.series_id desc"
);

pub async fn listening(
    app: State<App>,
    user: User,
    Query(query): Query<PageQuery>,
) -> Result<Json<Page<Entry>>> {
    started(app, user, query, LISTENING).await
}

pub async fn finished(
    app: State<App>,
    user: User,
    Query(query): Query<PageQuery>,
) -> Result<Json<Page<Entry>>> {
    started(app, user, query, FINISHED).await
}

async fn started(
    State(app): State<App>,
    user: User,
    query: PageQuery,
    sql: &'static str,
) -> Result<Json<Page<Entry>>> {
    app.db
        .read(move |connection| {
            let [date, item] = query.after([i64::MAX; 2])?;
            let mut statement = connection.prepare_cached(sql)?;
            query.page(statement.query([user.id, date, item])?, |row| {
                let item = Item::read(row)?;
                let progress = Progress::read(row, Item::COLUMNS, item.id, item.duration_ms)?;
                let key = [row.get(Item::COLUMNS + 4)?, item.id];
                Ok((Entry { item, progress: Some(progress) }, key))
            })
        })
        .await
        .map(Json)
}

pub async fn next(
    State(app): State<App>,
    user: User,
    Query(query): Query<PageQuery>,
) -> Result<Json<Page<Entry>>> {
    app.db
        .read(move |connection| {
            let [date, item, series] = query.after([i64::MAX; 3])?;
            let mut statement = connection.prepare_cached(NEXT)?;
            let mut page = query.page(statement.query([user.id, date, item, series])?, |row| {
                let first = Item::COLUMNS;
                let key = [row.get(first)?, row.get(first + 1)?, row.get(first + 2)?];
                Ok((Entry { item: Item::read(row)?, progress: None }, key))
            })?;
            // A series inside a larger one often leads to the same book.
            let mut seen = HashSet::new();
            page.items.retain(|entry| seen.insert(entry.item.id));
            Ok(page)
        })
        .await
        .map(Json)
}
