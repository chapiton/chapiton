//! What each person listened to: one row for each sitting.
//!
//! The rows of one device and one book never overlap in time. This is how a
//! report that comes twice is known, and why nobody hears more than 24 hours a
//! day.

use axum::{
    Json,
    extract::{Query, State},
};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};

use super::{
    DAY_MS, MINUTE_MS, duration,
    lists::{Page, PageQuery},
    within,
};
use crate::{
    Result,
    accounts::User,
    app::{App, now_ms},
};

/// A longer pause starts a new sitting.
const PAUSE_MS: i64 = 10 * MINUTE_MS;
/// The buttons that skip a few seconds do not start a new sitting.
const SKIP_MS: i64 = MINUTE_MS;
/// No player goes faster.
const MAX_SPEED: i64 = 4;

/// Whether someone who was at `from` can be at `to` after listening for
/// `heard`. If not, there was a jump.
pub fn follows(from: i64, to: i64, heard: i64) -> bool {
    (from - SKIP_MS..=from + heard * MAX_SPEED + SKIP_MS).contains(&to)
}

/// Adds what was heard until `at`, and returns how much of it is new: nothing
/// for a report that came before.
pub fn add(
    t: &Transaction,
    user: &User,
    item: i64,
    position: i64,
    listened_ms: i64,
    at: i64,
) -> Result<i64> {
    let counted: bool = t
        .prepare_cached(
            "select exists (select 1 from listening where user_id = ?1 and item_id = ?2
                 and device = ?3 and updated_at >= ?4 and started_at < ?4)",
        )?
        .query_row(params![user.id, item, user.device, at], |row| row.get(0))?;
    if counted {
        return Ok(0);
    }
    let last: Option<(i64, i64, i64)> = t
        .prepare_cached(
            "select id, updated_at, to_ms from listening where user_id = ?1 and item_id = ?2
                 and device = ?3 and updated_at < ?4 order by updated_at desc, id desc limit 1",
        )?
        .query_row(params![user.id, item, user.device, at], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
        .optional()?;

    let since_last = last.map_or(at, |(_, ended_at, _)| at - ended_at);
    let heard = listened_ms.min(DAY_MS).min(since_last);
    if heard <= 0 {
        return Ok(0);
    }
    if let Some((id, _, to)) = last
        && since_last - heard <= PAUSE_MS
        && follows(to, position, heard)
    {
        // The furthest place: going back a little many times must not erase it.
        t.prepare_cached(
            "update listening set updated_at = ?2, to_ms = max(to_ms, ?3),
                 listened_ms = listened_ms + ?4 where id = ?1",
        )?
        .execute([id, at, position, heard])?;
    } else {
        t.prepare_cached(
            "insert into listening (user_id, item_id, device, started_at, updated_at, from_ms,
                 to_ms, listened_ms) values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        )?
        .execute(params![
            user.id,
            item,
            user.device,
            at - heard,
            at,
            (position - heard).max(0),
            position,
            heard
        ])?;
    }
    Ok(heard)
}

/// How much was heard in the sitting of this device that ends at `ended_at`.
pub fn length(t: &Transaction, user: &User, item: i64, ended_at: i64) -> Result<i64> {
    let sql = "select listened_ms from listening where user_id = ?1 and item_id = ?2
                   and device = ?3 and updated_at = ?4";
    let values = params![user.id, item, user.device, ended_at];
    Ok(t.prepare_cached(sql)?.query_row(values, |row| row.get(0))?)
}

/// Whether this device says that the book was heard after this date.
pub fn heard_after(t: &Transaction, user: &User, item: i64, date: i64) -> Result<bool> {
    let sql = "select exists (select 1 from listening where user_id = ?1 and item_id = ?2
                   and device = ?3 and updated_at > ?4)";
    let values = params![user.id, item, user.device, date];
    Ok(t.prepare_cached(sql)?.query_row(values, |row| row.get(0))?)
}

/// The last sitting first.
pub const SITTINGS: &str =
    "select id, device, started_at, updated_at, from_ms, to_ms, listened_ms from listening
     where user_id = ?1 and item_id = ?2 and (updated_at, id) < (?3, ?4)
     order by updated_at desc, id desc";

#[derive(Serialize)]
pub struct Sitting {
    id: i64,
    device: String,
    started_at: i64,
    ended_at: i64,
    from_ms: i64,
    /// The furthest place reached.
    to_ms: i64,
    listened_ms: i64,
}

#[derive(Deserialize)]
pub struct OfItem {
    item: i64,
}

pub async fn sittings(
    State(app): State<App>,
    user: User,
    Query(OfItem { item }): Query<OfItem>,
    Query(query): Query<PageQuery>,
) -> Result<Json<Page<Sitting>>> {
    app.db
        .read(move |connection| {
            let duration = duration(connection, item)?;
            let [ended_at, id] = query.after([i64::MAX; 2])?;
            let mut statement = connection.prepare_cached(SITTINGS)?;
            query.page(statement.query([user.id, item, ended_at, id])?, |row| {
                let sitting = Sitting {
                    id: row.get(0)?,
                    device: row.get(1)?,
                    started_at: row.get(2)?,
                    ended_at: row.get(3)?,
                    from_ms: within(row.get(4)?, duration),
                    to_ms: within(row.get(5)?, duration),
                    listened_ms: row.get(6)?,
                };
                let key = [sitting.ended_at, sitting.id];
                Ok((sitting, key))
            })
        })
        .await
        .map(Json)
}

#[derive(Deserialize)]
pub struct Period {
    days: Option<i64>,
    /// How far the clock of this person is from UTC.
    offset_minutes: Option<i64>,
}

/// Over the period only.
#[derive(Serialize)]
pub struct Stats {
    /// Every day until today, also those without listening.
    days: Vec<Day>,
    listened_ms: i64,
    finished: i64,
}

#[derive(Serialize)]
struct Day {
    /// As YYYY-MM-DD. A time would become the day before in another time zone.
    date: String,
    listened_ms: i64,
}

pub const SINCE: &str = "select started_at, updated_at, listened_ms from listening
     where user_id = ?1 and updated_at > ?2";

pub async fn stats(
    State(app): State<App>,
    user: User,
    Query(period): Query<Period>,
) -> Result<Json<Stats>> {
    let days = period.days.unwrap_or(30).clamp(1, 366);
    let offset = period.offset_minutes.unwrap_or(0).clamp(-24 * 60, 24 * 60) * MINUTE_MS;
    let today = (now_ms() + offset).div_euclid(DAY_MS);
    app.db
        .read(move |connection| stats_until(connection, user.id, today, days, offset))
        .await
        .map(Json)
}

/// `today` is a number of days since 1970, on the clock of this person.
fn stats_until(
    connection: &Connection,
    user: i64,
    today: i64,
    days: i64,
    offset: i64,
) -> Result<Stats> {
    let first = today - days + 1;
    let start = first * DAY_MS - offset;
    let mut heard = vec![0; days as usize];
    let mut statement = connection.prepare_cached(SINCE)?;
    let mut rows = statement.query([user, start])?;
    while let Some(row) = rows.next()? {
        // In local time. Many listen until after midnight: each day gets its
        // share.
        let from = row.get::<_, i64>(0)? + offset;
        let to = row.get::<_, i64>(1)? + offset;
        let listened: i64 = row.get(2)?;
        for (day, heard) in
            (first..).zip(&mut heard).skip_while(|(day, _)| (day + 1) * DAY_MS <= from)
        {
            let part = to.min((day + 1) * DAY_MS) - from.max(day * DAY_MS);
            if part <= 0 {
                break;
            }
            *heard += (listened as f64 * part as f64 / (to - from) as f64).round() as i64;
        }
    }
    let listened_ms = heard.iter().sum();
    let mut date = connection.prepare_cached("select date(?1, 'unixepoch')")?;
    let days = (first..)
        .zip(heard)
        .map(|(day, listened_ms)| {
            let date = date.query_row([day * DAY_MS / 1000], |row| row.get(0))?;
            Ok(Day { date, listened_ms })
        })
        .collect::<Result<_>>()?;
    let finished = connection
        .prepare_cached(
            "select count(*) from progress
             where user_id = ?1 and finished_at is not null and finished_at >= ?2",
        )?
        .query_row([user, start], |row| row.get(0))?;
    Ok(Stats { days, listened_ms, finished })
}
