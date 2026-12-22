//! Where each person is in each book.
//!
//! The newest report wins, by the time when the person was there and not by the
//! time when it arrives. Only what was heard moves a position: a player that
//! has just loaded says 0, and a tap on a chapter is not yet a choice.

use std::collections::BTreeSet;

use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use rusqlite::{Connection, OptionalExtension, Row, Transaction, params};
use serde::{Deserialize, Serialize};

use super::{MAX_POSITION_MS, MINUTE_MS, duration, history, within};
use crate::{
    Error, Result,
    accounts::User,
    app::{App, now_ms},
};

const MAX_REPORTS: usize = 200;
/// In the year 5138. Sums of two dates below it never overflow.
const MAX_DATE: i64 = 100_000_000_000_000;
/// In 2020, before there was anything to listen to here. A clock that was never
/// set says 1970, or the year when the device was made.
const MIN_DATE: i64 = 1_577_836_800_000;
/// Less than this after a jump is not yet a choice: a player that starts at 0
/// before it goes to the right place, or a wrong tap that is corrected at once.
const CHOICE_MS: i64 = 5000;

#[derive(Serialize)]
pub struct Progress {
    item_id: i64,
    position_ms: i64,
    listened_at: i64,
    started_at: i64,
    finished_at: Option<i64>,
}

impl Progress {
    /// Reads position_ms, listened_at, started_at and finished_at, from the
    /// column number `first`.
    pub fn read(row: &Row, first: usize, item: i64, duration: i64) -> rusqlite::Result<Self> {
        Ok(Self {
            item_id: item,
            position_ms: within(row.get(first)?, duration),
            listened_at: row.get(first + 1)?,
            started_at: row.get(first + 2)?,
            finished_at: row.get(first + 3)?,
        })
    }
}

pub fn find(connection: &Connection, user: i64, item: i64) -> Result<Option<Progress>> {
    let progress = connection
        .prepare_cached(
            "select duration_ms, position_ms, listened_at, started_at, finished_at
             from progress join item on item.id = item_id where user_id = ?1 and item_id = ?2",
        )?
        .query_row([user, item], |row| Progress::read(row, 1, item, row.get(0)?))
        .optional()?;
    Ok(progress)
}

#[derive(Deserialize)]
pub struct Report {
    /// Not in a report about the book of the address.
    #[serde(default)]
    pub(crate) item_id: i64,
    /// Without it, or at 0, only `finished` counts.
    pub(crate) position_ms: Option<i64>,
    /// When the person was there, by the clock of the device.
    pub(crate) listened_at: i64,
    /// How much was heard since the last report, in real time at any speed.
    pub(crate) listened_ms: Option<i64>,
    pub(crate) finished: Option<bool>,
}

#[derive(Deserialize)]
pub struct OneReport {
    sent_at: Option<i64>,
    #[serde(flatten)]
    report: Report,
}

/// What a phone kept while it was offline, in the order in which it was heard.
#[derive(Deserialize)]
pub struct Queue {
    /// What the clock of the device says now, so that a wrong one is noticed.
    sent_at: Option<i64>,
    reports: Vec<Report>,
}

/// Answers with the position that is now stored, or null.
pub async fn save(
    State(app): State<App>,
    user: User,
    Path(item): Path<i64>,
    Json(OneReport { sent_at, mut report }): Json<OneReport>,
) -> Result<Json<Option<Progress>>> {
    report.item_id = item;
    app.db
        .write(move |t| {
            duration(t, item)?;
            save_all(t, &user, sent_at, vec![report])?;
            find(t, user.id, item)
        })
        .await
        .map(Json)
}

/// Answers with the positions that are now stored for these books. A book that
/// was deleted meanwhile is left out: it must not hold up the others.
pub async fn save_queue(
    State(app): State<App>,
    user: User,
    Json(queue): Json<Queue>,
) -> Result<Json<Vec<Progress>>> {
    if queue.reports.len() > MAX_REPORTS {
        return Err(Error::BadRequest("200 reports at most"));
    }
    app.db
        .write(move |t| {
            let items: BTreeSet<_> = queue.reports.iter().map(|report| report.item_id).collect();
            save_all(t, &user, queue.sent_at, queue.reports)?;
            find_all(t, user.id, items)
        })
        .await
        .map(Json)
}

fn find_all(
    connection: &Connection,
    user: i64,
    items: impl IntoIterator<Item = i64>,
) -> Result<Vec<Progress>> {
    items.into_iter().filter_map(|item| find(connection, user, item).transpose()).collect()
}

fn save_all(
    t: &Transaction,
    user: &User,
    sent_at: Option<i64>,
    mut reports: Vec<Report>,
) -> Result<()> {
    let now = now_ms();
    correct_dates(&mut reports, sent_at, now);
    for report in reports {
        apply(t, user, &report, report.listened_at, now)?;
    }
    Ok(())
}

/// Brings the dates of a device to the clock of the server, and sorts by them.
fn correct_dates(reports: &mut [Report], sent_at: Option<i64>, now: i64) {
    for report in &mut *reports {
        report.listened_at = report.listened_at.clamp(0, MAX_DATE);
    }
    // Nobody listened in the future: without `sent_at`, a clock that is still
    // ahead is noticed in the last report.
    let last = reports.last().map_or(0, |report| report.listened_at);
    let clock = sent_at.map_or(last.max(now), |sent_at| sent_at.clamp(0, MAX_DATE));
    let all = correction(now, clock);
    // Some dates may still be impossible: the clock was wrong for a while, and
    // is right again. They come just before what was heard next.
    let first = if now < MIN_DATE { 0 } else { MIN_DATE };
    let possible = |date: i64| (first..=now + MINUTE_MS).contains(&date);
    let mut next = now;
    // What the clock said after this report, and what was added to it.
    let (mut later, mut add) = (clock, all);
    for report in reports.iter_mut().rev() {
        let said = report.listened_at;
        if said >= MIN_DATE && possible(said + all) {
            add = all;
        } else if said > later || !possible(said + add) {
            // A clock that goes back was started again: another correction.
            add = correction(next, said);
        }
        later = said;
        report.listened_at = (said + add).max(0);
        next = report.listened_at - MINUTE_MS;
    }
    reports.sort_by_key(|report| report.listened_at);
}

/// What to add to the dates of a device whose clock says `clock`. In whole
/// minutes: the same reports sent again get the same dates. Less than one is
/// the time that the network took, and not a wrong clock.
fn correction(now: i64, clock: i64) -> i64 {
    let late = now - clock;
    if late.abs() < MINUTE_MS {
        return 0;
    }
    (late + MINUTE_MS / 2).div_euclid(MINUTE_MS) * MINUTE_MS
}

#[derive(Default)]
struct Stored {
    position_ms: i64,
    listened_at: i64,
    finished_at: Option<i64>,
}

pub(crate) fn apply(
    t: &Transaction,
    user: &User,
    report: &Report,
    at: i64,
    now: i64,
) -> Result<()> {
    let duration = match duration(t, report.item_id) {
        Err(Error::NotFound) => return Ok(()),
        duration => duration?,
    };
    let sql = "select position_ms, listened_at, finished_at from progress
               where user_id = ?1 and item_id = ?2";
    let stored = t
        .prepare_cached(sql)?
        .query_row([user.id, report.item_id], |row| {
            Ok(Stored {
                position_ms: row.get(0)?,
                listened_at: row.get(1)?,
                finished_at: row.get(2)?,
            })
        })
        .optional()?;
    let is_new = stored.is_none();
    let stored = stored.unwrap_or_default();

    // Whoever has heard something is not at 0: a player says so when it closes.
    let position = report.position_ms.map(|position| position.clamp(0, MAX_POSITION_MS));
    let position = position.filter(|position| *position > 0);
    let heard = match position {
        Some(position) => {
            let listened = report.listened_ms.unwrap_or(0);
            history::add(t, user, report.item_id, position, listened, at)?
        }
        None => 0,
    };
    let follows = history::follows(stored.position_ms, position.unwrap_or(0), heard);
    let nothing_to_lose = stored.finished_at.is_none() && (stored.position_ms == 0 || follows);
    let chosen = heard > 0
        && (nothing_to_lose || history::length(t, user, report.item_id, at)? >= CHOICE_MS);

    let at = at.min(now);
    // The clock of the server was wrong too if it wrote a date in the future.
    // Waiting for that date would refuse every position until then.
    let past = |date: i64| if date > now + MINUTE_MS { 0 } else { date };
    // At 0 nothing was heard yet: the book was only marked.
    let last_heard = if stored.position_ms > 0 { past(stored.listened_at) } else { 0 };
    let last_finished = stored.finished_at.map_or(0, past);
    let moved = position.filter(|_| chosen && at >= last_heard);
    // The clock of another device may be a little late: a tap on it seems to come
    // before the last position. On one device, the player only closed meanwhile.
    let is_last = at >= last_heard.max(last_finished)
        || at >= last_heard - MINUTE_MS
            && last_finished <= last_heard
            && !history::heard_after(t, user, report.item_id, at + CHOICE_MS)?;
    let marked = report.finished.filter(|_| is_last);
    if moved.is_none() && marked.is_none() {
        return Ok(());
    }

    let position = moved.unwrap_or(stored.position_ms);
    let finished = marked.unwrap_or_else(|| {
        // Only one wrong tap away from the end is not the end.
        let arrived = stored.finished_at.is_some() || follows;
        // Or it was marked as finished after this was heard, or while it was.
        in_credits(position, duration) && arrived || last_finished > at - heard
    });
    // Nobody is in the middle of a book that was never started, nor of one that
    // was only marked as finished by mistake: "resume" must not play it. A row
    // that exists stays: it may hold the date when the book was started.
    let never_heard = position == 0 && !finished;
    if never_heard && is_new {
        return Ok(());
    }
    t.prepare_cached(
        "insert into progress
             (user_id, item_id, position_ms, listened_at, started_at, finished_at, hidden)
         values (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         on conflict (user_id, item_id) do update set position_ms = excluded.position_ms,
             listened_at = excluded.listened_at, finished_at = excluded.finished_at,
             hidden = excluded.hidden",
    )?
    .execute(params![
        user.id,
        report.item_id,
        position,
        if moved.is_some() || is_new { at } else { stored.listened_at },
        at - heard,
        finished.then(|| stored.finished_at.unwrap_or(at)),
        never_heard,
    ])?;
    Ok(())
}

/// Credits last a minute at most in a long book, and less in a short one: 36
/// seconds for half an hour. A share of the duration alone would skip the last
/// chapter of a book of 60 hours.
fn in_credits(position: i64, duration: i64) -> bool {
    let credits = (duration / 50).min(MINUTE_MS);
    // Far beyond the end, the device plays another version of the book, or the
    // scan has lost a file: nobody knows where the end is.
    duration > 0 && (duration - credits..=duration + MINUTE_MS).contains(&position)
}

#[derive(Deserialize)]
pub struct Items {
    items: String,
}

pub async fn of_items(
    State(app): State<App>,
    user: User,
    Query(query): Query<Items>,
) -> Result<Json<Vec<Progress>>> {
    let ids = query.items.split(',').filter(|id| !id.is_empty()).take(MAX_REPORTS + 1);
    let items: Option<Vec<i64>> = ids.map(|id| id.trim().parse().ok()).collect();
    let items = items.ok_or(Error::BadRequest("items are numbers with commas between them"))?;
    if items.len() > MAX_REPORTS {
        return Err(Error::BadRequest("200 books at most"));
    }
    app.db.read(move |connection| find_all(connection, user.id, items)).await.map(Json)
}

/// Takes a book off the home page. Its position stays.
pub async fn hide(State(app): State<App>, user: User, Path(item): Path<i64>) -> Result<StatusCode> {
    let sql = "update progress set hidden = 1 where user_id = ?1 and item_id = ?2";
    let hidden = app.db.write(move |t| Ok(t.execute(sql, [user.id, item])?)).await?;
    if hidden == 0 { Err(Error::NotFound) } else { Ok(StatusCode::NO_CONTENT) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A small computer without a battery starts in 1970, and the phone knows
    /// better. What the phone says still keeps its order and its distances.
    #[test]
    fn a_server_in_1970_keeps_the_order() {
        let now = 60 * MINUTE_MS;
        let sent_at = MIN_DATE + 1000 * MINUTE_MS;
        let ago = [600, 20, 10].map(|minutes| sent_at - minutes * MINUTE_MS);
        let mut reports = ago.map(|listened_at| Report {
            item_id: 1,
            position_ms: None,
            listened_at,
            listened_ms: None,
            finished: None,
        });
        correct_dates(&mut reports, Some(sent_at), now);
        let [before, first, last] = reports.map(|report| report.listened_at);
        assert_eq!((first, last), (40 * MINUTE_MS, 50 * MINUTE_MS));
        assert!((0..first).contains(&before), "{before}");
    }
}
