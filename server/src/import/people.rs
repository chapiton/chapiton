//! Writes what a person did on the other server, by the rules of `listen`.

use rusqlite::{OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};

use super::{
    matching::Books,
    source::{self, milliseconds},
};
use crate::{
    Error, Result,
    accounts::{Role, User},
    app::{App, now_ms},
    jobs::Task,
    listen::{
        MAX_POSITION_MS,
        progress::{self, Report},
    },
};

const MINUTE_MS: i64 = 60 * 1000;
/// In one transaction, so that the others who listen do not wait.
const BATCH: usize = 100;
/// Where the places of an import come from, in the history of the person.
const DEVICE: &str = "Audiobookshelf";
/// The least that `listen` takes for a choice and not for a wrong tap. The other
/// server does not say how much was heard, so it is not counted as more.
const HEARD_MS: i64 = 5000;
/// For a position without a date: anything heard here is newer.
const LONG_AGO: i64 = 1;

/// Why a position or a bookmark is not brought here.
#[derive(Default, Serialize, Deserialize)]
pub struct LeftOut {
    podcasts: usize,
    /// The book was opened, and nothing was heard.
    not_started: usize,
    /// Positions in books that are not here.
    not_here: usize,
    /// Bookmarks in books that are not here, without a place, or with a note
    /// that is too long.
    bookmarks: usize,
}

/// What can be written for one person.
#[derive(Default)]
pub struct Found {
    pub positions: Vec<Position>,
    pub bookmarks: Vec<Bookmark>,
    pub left_out: LeftOut,
}

#[derive(Clone)]
pub struct Position {
    item: i64,
    position_ms: i64,
    /// When the person was there, or finished the book.
    at: i64,
    started_at: Option<i64>,
    finished: bool,
    hidden: bool,
}

#[derive(Clone)]
pub struct Bookmark {
    item: i64,
    position_ms: i64,
    note: String,
    created_at: i64,
}

impl Found {
    pub fn new(person: source::Person, books: &Books) -> Self {
        let now = now_ms();
        let mut found = Self::default();
        for there in person.positions.unwrap_or_default() {
            let position_ms = milliseconds(there.current_time);
            if !there.episode.text.is_empty() {
                found.left_out.podcasts += 1;
            } else if position_ms <= 0 && !there.is_finished {
                found.left_out.not_started += 1;
            } else if let Some(item) = books.here(&there.book) {
                let finished_at = date(there.finished_at, now).filter(|_| there.is_finished);
                let started_at = date(there.started_at, now);
                let at = finished_at.or(date(there.last_update, now)).or(started_at);
                found.positions.push(Position {
                    item,
                    position_ms,
                    at: at.unwrap_or(LONG_AGO),
                    started_at,
                    finished: there.is_finished,
                    hidden: there.hidden,
                });
            } else {
                found.left_out.not_here += 1;
            }
        }
        // Two books there may be one here: its last position comes last.
        found.positions.sort_by_key(|position| position.at);
        for there in person.bookmarks.unwrap_or_default() {
            let is_whole = there.time >= 0.0 && !there.note.is_cut;
            match books.here(&there.book).filter(|_| is_whole) {
                Some(item) => found.bookmarks.push(Bookmark {
                    item,
                    position_ms: milliseconds(there.time).min(MAX_POSITION_MS),
                    note: there.note.text,
                    created_at: date(there.created_at, now).unwrap_or(now),
                }),
                None => found.left_out.bookmarks += 1,
            }
        }
        found
    }
}

/// `None` for a date that is missing, or that has not come yet.
fn date(milliseconds: f64, now: i64) -> Option<i64> {
    let date = milliseconds as i64;
    (date > 0 && date <= now + MINUTE_MS).then_some(date)
}

/// An account here. The number of one that is removed goes to the next one, who
/// must not get the places of somebody else: the date tells them apart.
#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct Owner {
    pub id: i64,
    pub created_at: i64,
}

/// How much of `Found` was written, and how much was here already, or older
/// than what the person did here.
#[derive(Default, Serialize, Deserialize)]
pub struct Written {
    positions: usize,
    positions_unchanged: usize,
    bookmarks: usize,
    bookmarks_unchanged: usize,
}

pub async fn write(
    app: &App,
    task: &Task,
    owner: Owner,
    found: Found,
    written: &mut Written,
) -> Result<()> {
    for batch in found.positions.chunks(BATCH) {
        task.stop.check()?;
        let positions = batch.to_vec();
        let new = in_account(app, owner, move |t, user| {
            count(&positions, |position| write_position(t, user, position))
        })
        .await?;
        written.positions += new;
        written.positions_unchanged += batch.len() - new;
    }
    for batch in found.bookmarks.chunks(BATCH) {
        task.stop.check()?;
        let bookmarks = batch.to_vec();
        let new = in_account(app, owner, move |t, user| {
            count(&bookmarks, |bookmark| write_bookmark(t, user, bookmark))
        })
        .await?;
        written.bookmarks += new;
        written.bookmarks_unchanged += batch.len() - new;
    }
    Ok(())
}

async fn in_account<T: Send + 'static>(
    app: &App,
    owner: Owner,
    work: impl FnOnce(&Transaction, &User) -> Result<T> + Send + 'static,
) -> Result<T> {
    app.db
        .write(move |t| {
            let sql = "select id, name, role = 'admin' from user
                 where id = ?1 and created_at = ?2";
            let user = t
                .query_row(sql, [owner.id, owner.created_at], |row| {
                    Ok(User {
                        id: row.get(0)?,
                        name: row.get(1)?,
                        role: if row.get(2)? { Role::Admin } else { Role::Listener },
                        session: 0,
                        device: DEVICE.to_owned(),
                    })
                })
                .optional()?;
            work(t, &user.ok_or(Error::Conflict("this account was removed during the import"))?)
        })
        .await
}

fn count<T>(all: &[T], mut write: impl FnMut(&T) -> Result<bool>) -> Result<usize> {
    let mut written = 0;
    for one in all {
        written += usize::from(write(one)?);
    }
    Ok(written)
}

#[derive(PartialEq)]
struct Stored {
    position_ms: i64,
    listened_at: i64,
    finished_at: Option<i64>,
}

/// Returns whether the person is now somewhere else, or has finished the book.
fn write_position(t: &Transaction, user: &User, new: &Position) -> Result<bool> {
    let before = stored(t, user.id, new.item)?;
    // An earlier import brought it. The person may have said since, without
    // listening, that the book is not finished.
    if before.as_ref().is_some_and(|(before, _)| before.listened_at == new.at) {
        return Ok(false);
    }
    // An older place does not move the person, but it goes to the history.
    let report = Report {
        item_id: new.item,
        position_ms: Some(new.position_ms),
        listened_at: new.at,
        listened_ms: Some(HEARD_MS),
        finished: new.finished.then_some(true),
    };
    progress::apply(t, user, &report, new.at, now_ms())?;
    let Some((after, _)) = stored(t, user.id, new.item)? else {
        // The book was removed in the meantime.
        return Ok(false);
    };
    // Whoever hid the book here since the last import, or listened to it,
    // knows better than the other server.
    let (is_new, hidden) = match before {
        Some((before, was_hidden)) if before == after => (false, was_hidden),
        _ => (true, new.hidden),
    };
    t.prepare_cached(
        "update progress set hidden = ?3, started_at = min(started_at, coalesce(?4, started_at))
         where user_id = ?1 and item_id = ?2",
    )?
    .execute(params![user.id, new.item, hidden, new.started_at])?;
    Ok(is_new)
}

/// And whether the book is hidden.
fn stored(t: &Transaction, user: i64, item: i64) -> Result<Option<(Stored, bool)>> {
    let stored = t
        .prepare_cached(
            "select position_ms, listened_at, finished_at, hidden from progress
             where user_id = ?1 and item_id = ?2",
        )?
        .query_row([user, item], |row| {
            let stored = Stored {
                position_ms: row.get(0)?,
                listened_at: row.get(1)?,
                finished_at: row.get(2)?,
            };
            Ok((stored, row.get(3)?))
        })
        .optional()?;
    Ok(stored)
}

/// A bookmark at the same place stays as it is here.
fn write_bookmark(t: &Transaction, user: &User, new: &Bookmark) -> Result<bool> {
    let added = t
        .prepare_cached(
            "insert into bookmark (user_id, item_id, position_ms, note, created_at)
             select ?1, id, ?3, ?4, ?5 from item where id = ?2
             on conflict (user_id, item_id, position_ms) do nothing",
        )?
        .execute(params![user.id, new.item, new.position_ms, new.note, new.created_at])?;
    Ok(added > 0)
}
