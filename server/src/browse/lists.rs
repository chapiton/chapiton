//! Lists that people make themselves, private or shared.
//!
//! The books of a list have positions with room between them: adding or moving
//! one writes one row, however long the list is.

use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use rusqlite::{Connection, OptionalExtension, Row, Transaction, params};
use serde::{Deserialize, Serialize};

use super::Part;
use crate::{
    Error, Result,
    accounts::User,
    app::now_ms,
    catalog::{BAD_CURSOR, Item, Page, check_exists, item_columns, page_size, split_cursor},
    db::Db,
};

const MAX_LISTS: i64 = 200;
const MAX_BOOKS: i64 = 5000;
const MAX_NAME: usize = 100;
/// Between two books. Twenty books can be moved to the same place before the
/// list has to be numbered again.
const ROOM: i64 = 1 << 20;

macro_rules! list_columns {
    () => {
        "id, name, shared, books, user_id = ?1,
         (select name from user where user.id = user_id), created_at, updated_at"
    };
}

/// Those of the person, and those that others share.
pub const ALL: &str = concat!(
    "select ",
    list_columns!(),
    " from (
         select * from list where user_id = ?1 and (name, id) > (?2, ?3)
         union all
         select * from list where shared = 1 and user_id <> ?1 and (name, id) > (?2, ?3))
     order by name, id limit ?4"
);

pub const BOOKS: &str = concat!(
    "select ",
    item_columns!(),
    ", position from list_item cross join item on item.id = item_id
     where list_id = ?1 and position > ?2 order by position limit ?3"
);

pub const LAST: &str = "select max(position) from list_item where list_id = ?1";

/// Without counting the book that moves.
pub const JUST_BEFORE: &str = "select position from list_item
     where list_id = ?1 and position < ?2 and item_id <> ?3 order by position desc limit 1";

#[derive(Serialize)]
pub struct List {
    id: i64,
    name: String,
    shared: bool,
    books: i64,
    /// Whether the person who asks may change it.
    mine: bool,
    owner: String,
    created_at: i64,
    updated_at: i64,
}

impl List {
    fn read(row: &Row) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get(0)?,
            name: row.get(1)?,
            shared: row.get(2)?,
            books: row.get(3)?,
            mine: row.get(4)?,
            owner: row.get(5)?,
            created_at: row.get(6)?,
            updated_at: row.get(7)?,
        })
    }
}

/// The private list of someone else does not exist, for administrators too.
fn visible(connection: &Connection, user: i64, id: i64) -> Result<List> {
    let sql = concat!(
        "select ",
        list_columns!(),
        " from list where id = ?2 and (user_id = ?1 or shared = 1)"
    );
    let list = connection.prepare_cached(sql)?.query_row([user, id], List::read).optional()?;
    list.ok_or(Error::NotFound)
}

fn owned(t: &Transaction, user: i64, id: i64) -> Result<List> {
    let list = visible(t, user, id)?;
    if list.mine { Ok(list) } else { Err(Error::Forbidden) }
}

fn check_name(name: &str) -> Result<&str> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > MAX_NAME {
        return Err(Error::BadRequest("a list has a name of 1 to 100 characters"));
    }
    Ok(name)
}

pub async fn all(
    State(db): State<Db>,
    user: User,
    Query(part): Query<Part>,
) -> Result<Json<Page<List>>> {
    db.read(move |connection| {
        let (id, name) = part.after.as_deref().map_or(Ok((i64::MIN, "")), split_cursor)?;
        let limit = page_size(part.limit);
        let mut statement = connection.prepare_cached(ALL)?;
        let rows = statement.query(params![user.id, name, id, limit as i64 + 1])?;
        Page::read(rows, limit, List::read, |row| {
            Ok(format!("{}:{}", row.get::<_, i64>(0)?, row.get_ref(1)?.as_str()?))
        })
    })
    .await
    .map(Json)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewList {
    name: String,
    #[serde(default)]
    shared: bool,
}

pub async fn create(
    State(db): State<Db>,
    user: User,
    Json(new): Json<NewList>,
) -> Result<(StatusCode, Json<List>)> {
    let list = db
        .write(move |t| {
            let name = check_name(&new.name)?;
            let sql = "select count(*) from list where user_id = ?1";
            if t.query_row(sql, [user.id], |row| row.get::<_, i64>(0))? >= MAX_LISTS {
                return Err(Error::Conflict("a person has at most 200 lists"));
            }
            t.execute(
                "insert into list (user_id, name, shared, created_at, updated_at)
                 values (?1, ?2, ?3, ?4, ?4)",
                params![user.id, name, new.shared, now_ms()],
            )?;
            visible(t, user.id, t.last_insert_rowid())
        })
        .await?;
    Ok((StatusCode::CREATED, Json(list)))
}

pub async fn one(State(db): State<Db>, user: User, Path(id): Path<i64>) -> Result<Json<List>> {
    db.read(move |connection| visible(connection, user.id, id)).await.map(Json)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListChange {
    name: Option<String>,
    shared: Option<bool>,
}

pub async fn change(
    State(db): State<Db>,
    user: User,
    Path(id): Path<i64>,
    Json(change): Json<ListChange>,
) -> Result<Json<List>> {
    db.write(move |t| {
        owned(t, user.id, id)?;
        let name = change.name.as_deref().map(check_name).transpose()?;
        t.execute(
            "update list set name = coalesce(?2, name), shared = coalesce(?3, shared),
                 updated_at = ?4 where id = ?1",
            params![id, name, change.shared, now_ms()],
        )?;
        visible(t, user.id, id)
    })
    .await
    .map(Json)
}

pub async fn remove(State(db): State<Db>, user: User, Path(id): Path<i64>) -> Result<StatusCode> {
    db.write(move |t| {
        owned(t, user.id, id)?;
        t.execute("delete from list where id = ?1", [id])?;
        Ok(())
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn books(
    State(db): State<Db>,
    user: User,
    Path(id): Path<i64>,
    Query(part): Query<Part>,
) -> Result<Json<Page>> {
    db.read(move |connection| {
        visible(connection, user.id, id)?;
        let after = part.after.as_deref().map(str::parse).transpose().map_err(|_| BAD_CURSOR)?;
        let limit = page_size(part.limit);
        let mut statement = connection.prepare_cached(BOOKS)?;
        let rows = statement.query([id, after.unwrap_or(i64::MIN), limit as i64 + 1])?;
        Page::read(rows, limit, Item::read, |row| Ok(row.get::<_, i64>(Item::COLUMNS)?.to_string()))
    })
    .await
    .map(Json)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewBook {
    item: i64,
}

/// Adds a book at the end. One that is in the list already stays where it is.
pub async fn add_book(
    State(db): State<Db>,
    user: User,
    Path(id): Path<i64>,
    Json(new): Json<NewBook>,
) -> Result<StatusCode> {
    db.write(move |t| {
        let list = owned(t, user.id, id)?;
        check_exists(t, "select 1 from item where id = ?1", new.item)?;
        if position(t, id, new.item)?.is_some() {
            return Ok(StatusCode::NO_CONTENT);
        }
        if list.books >= MAX_BOOKS {
            return Err(Error::Conflict("a list has at most 5000 books"));
        }
        t.prepare_cached("insert into list_item (list_id, position, item_id) values (?1, ?2, ?3)")?
            .execute([id, last(t, id)? + ROOM, new.item])?;
        touch(t, id)?;
        Ok(StatusCode::CREATED)
    })
    .await
}

pub async fn remove_book(
    State(db): State<Db>,
    user: User,
    Path((id, item)): Path<(i64, i64)>,
) -> Result<StatusCode> {
    db.write(move |t| {
        owned(t, user.id, id)?;
        let sql = "delete from list_item where list_id = ?1 and item_id = ?2";
        if t.execute(sql, [id, item])? == 0 {
            return Err(Error::NotFound);
        }
        touch(t, id)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Move {
    /// The book that will come just after. `null` puts the book at the end.
    before: Option<i64>,
}

pub async fn move_book(
    State(db): State<Db>,
    user: User,
    Path((id, item)): Path<(i64, i64)>,
    Json(to): Json<Move>,
) -> Result<StatusCode> {
    db.write(move |t| {
        owned(t, user.id, id)?;
        position(t, id, item)?.ok_or(Error::NotFound)?;
        let new = match to.before {
            Some(next) if next == item => return Ok(()),
            Some(next) => match room_before(t, id, next, item)? {
                Some(position) => position,
                None => {
                    number_again(t, id)?;
                    room_before(t, id, next, item)?.ok_or(Error::Interrupted)?
                }
            },
            None => last(t, id)? + ROOM,
        };
        t.prepare_cached("update list_item set position = ?3 where list_id = ?1 and item_id = ?2")?
            .execute([id, item, new])?;
        touch(t, id)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

fn position(t: &Transaction, list: i64, item: i64) -> Result<Option<i64>> {
    let position = t
        .prepare_cached("select position from list_item where list_id = ?1 and item_id = ?2")?
        .query_row([list, item], |row| row.get(0))
        .optional()?;
    Ok(position)
}

/// 0 for an empty list.
fn last(t: &Transaction, list: i64) -> Result<i64> {
    let last = t.prepare_cached(LAST)?.query_row([list], |row| row.get::<_, Option<_>>(0))?;
    Ok(last.unwrap_or(0))
}

/// The middle between the book `next` and the one before it. `None` when they
/// touch each other.
fn room_before(t: &Transaction, list: i64, next: i64, moved: i64) -> Result<Option<i64>> {
    let next = position(t, list, next)?;
    let next = next.ok_or(Error::BadRequest("the book to put it before is not in this list"))?;
    let previous: Option<i64> = t
        .prepare_cached(JUST_BEFORE)?
        .query_row([list, next, moved], |row| row.get(0))
        .optional()?;
    let previous = previous.unwrap_or(next - 2 * ROOM);
    Ok((next - previous > 1).then(|| previous + (next - previous) / 2))
}

/// Every new position is after all the old ones: two books never have the same
/// one on the way.
fn number_again(t: &Transaction, list: i64) -> Result<()> {
    t.execute(
        "update list_item set position = ?2 + place * ?3
         from (select item_id as book, row_number() over (order by position) as place
               from list_item where list_id = ?1)
         where list_id = ?1 and item_id = book",
        [list, last(t, list)?, ROOM],
    )?;
    Ok(())
}

fn touch(t: &Transaction, list: i64) -> Result<()> {
    t.prepare_cached("update list set updated_at = ?2 where id = ?1")?.execute([list, now_ms()])?;
    Ok(())
}
