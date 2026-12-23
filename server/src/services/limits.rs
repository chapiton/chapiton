//! The sites that said "too many", or that refused the account of the owner.
//!
//! It is the account that is limited, and not one book or one search: nobody asks
//! such a site for anything before its pause is over. The pauses are rows of the
//! database, so a restart does not end them.

use std::collections::HashMap;

use reqwest::{
    StatusCode,
    header::{HeaderMap, RETRY_AFTER},
};
use rusqlite::{OptionalExtension, Row, params};

use super::Answer;
use crate::{
    Result,
    app::{App, now_ms},
};

const MINUTE: i64 = 60 * 1000;
const HOUR: i64 = 60 * MINUTE;
/// After the first limits in a row. All the others last the longest.
const PAUSES: [i64; 3] = [HOUR, 4 * HOUR, 12 * HOUR];
const LONGEST: i64 = 24 * HOUR;
/// Whatever the site says.
const SHORTEST: i64 = MINUTE;
/// After a pause one book asks, and all the others wait for its answer. No answer
/// takes as long as this.
const TURN: i64 = 10 * MINUTE;

/// Nothing is asked of a site until then.
#[derive(Debug, Clone)]
pub struct Pause {
    /// The word of a `Problem`: "busy" or "refused".
    pub problem: String,
    pub until: i64,
    /// The site was asked, and this is its answer.
    pub is_new: bool,
}

/// What is known of a site that was limited, and that gave nothing since.
pub(super) struct Known {
    /// How many limits in a row.
    pub count: i64,
    pause: Pause,
}

impl Known {
    /// If it is not over, for somebody who asks this much later than the others. The
    /// clock may have been ahead when it was written: none is longer than the
    /// longest one.
    pub fn pause(&self, later: i64) -> Option<Pause> {
        let until = self.pause.until + later;
        let is_on = (1..=LONGEST + later).contains(&(until - now_ms()));
        is_on.then(|| Pause { until, ..self.pause.clone() })
    }

    fn read(row: &Row) -> rusqlite::Result<Self> {
        let pause = Pause { problem: row.get(1)?, until: row.get(2)?, is_new: false };
        Ok(Self { count: row.get(0)?, pause })
    }
}

/// What an answer says about the account.
pub(super) struct Limit {
    problem: &'static str,
    /// How long the site wants to be left alone, if it says it.
    wait: Option<i64>,
}

impl Limit {
    /// `None` if the answer speaks about something else. Prowlarr hands on what a
    /// site says, and says the same while it leaves a site alone by itself. If
    /// `is_site`, nothing stands in between: a 401 is not about our own key then.
    pub fn of(answer: &Answer, is_site: bool) -> Option<Self> {
        let problem = match answer.status {
            StatusCode::TOO_MANY_REQUESTS => "busy",
            StatusCode::FORBIDDEN => "refused",
            StatusCode::UNAUTHORIZED if is_site => "refused",
            _ => return None,
        };
        Some(Self { problem, wait: wait(&answer.headers, now_ms()) })
    }

    /// How long to leave the site alone, after `before` other limits in a row. It
    /// knows best, but is not believed if it says "in a moment" again and again.
    fn pause(&self, before: i64) -> i64 {
        let step = |number: i64| {
            let number = usize::try_from(number).unwrap_or_default();
            PAUSES.get(number).copied().unwrap_or(LONGEST)
        };
        match self.wait {
            Some(wait) if before > 0 => wait.clamp(step(before - 1), LONGEST),
            Some(wait) => wait.clamp(SHORTEST, LONGEST),
            None => step(before),
        }
    }
}

/// By the number of the site.
pub(super) async fn all(app: &App) -> Result<HashMap<i64, Known>> {
    let sql = "select refusals, problem, until, indexer_id from tracker_pause";
    app.db
        .read(move |connection| {
            let mut statement = connection.prepare_cached(sql)?;
            let rows = statement.query_map([], |row| Ok((row.get(3)?, Known::read(row)?)))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
        .await
}

/// Before a site is asked for a torrent. Gives how many limits in a row it had, or
/// its pause.
pub(super) async fn begin(
    app: &App,
    indexer: i64,
    later: i64,
) -> Result<std::result::Result<i64, Pause>> {
    app.db
        .write(move |t| {
            let sql = "select refusals, problem, until from tracker_pause where indexer_id = ?1";
            let known = t.prepare_cached(sql)?.query_row([indexer], Known::read).optional()?;
            let Some(known) = known else { return Ok(Ok(0)) };
            if let Some(pause) = known.pause(later) {
                return Ok(Err(pause));
            }
            let sql = "update tracker_pause set until = ?2 where indexer_id = ?1";
            t.prepare_cached(sql)?.execute([indexer, now_ms() + TURN])?;
            Ok(Ok(known.count))
        })
        .await
}

/// The site was asked after `before` limits in a row, and this is the next one.
/// Others may have asked at the same second: all of it is one limit.
pub(super) async fn add(app: &App, indexer: i64, before: i64, limit: Limit) -> Result<Pause> {
    app.db
        .write(move |t| {
            let (now, count) = (now_ms(), before + 1);
            let until = now + limit.pause(before);
            let known = t
                .prepare_cached(
                    "insert into tracker_pause (indexer_id, refusals, problem, until)
                     values (?1, ?2, ?3, ?4)
                     on conflict do update set refusals = max(refusals, excluded.refusals),
                         problem = excluded.problem,
                         until = max(iif(until > ?5, 0, until), excluded.until)
                     returning refusals, problem, until",
                )?
                .query_row(
                    params![indexer, count, limit.problem, until, now + LONGEST],
                    Known::read,
                )?;
            tracing::warn!(indexer, limits = known.count, "a site is left alone for a while");
            Ok(Pause { is_new: true, ..known.pause })
        })
        .await
}

/// The site gave a torrent. If somebody else heard of a limit meanwhile, that one
/// counts.
pub(super) async fn end(app: &App, indexer: i64, before: i64) -> Result<()> {
    let sql = "delete from tracker_pause where indexer_id = ?1 and refusals = ?2";
    app.db.write(move |t| Ok(t.prepare_cached(sql)?.execute([indexer, before])?)).await?;
    Ok(())
}

/// In milliseconds, from "120" or from a date. A site that says 0 says nothing.
fn wait(headers: &HeaderMap, now: i64) -> Option<i64> {
    let text = headers.get(RETRY_AFTER)?.to_str().ok()?.trim();
    let wait = match text.parse::<u32>() {
        Ok(seconds) => i64::from(seconds) * 1000,
        Err(_) => date(text)? - now,
    };
    (wait > 0).then_some(wait)
}

/// "Wed, 21 Oct 2026 07:28:00 GMT", in milliseconds since 1970.
fn date(text: &str) -> Option<i64> {
    const MONTHS: [&str; 12] =
        ["Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec", "Jan", "Feb"];
    let parts: Vec<_> = text.split([' ', ':']).collect();
    let [_, day, month, year, hours, minutes, seconds, "GMT"] = parts[..] else { return None };
    let number = |text: &str| text.parse::<u16>().ok().map(i64::from);
    // A year that begins in March has the day that not all of them have at its end.
    let month = MONTHS.iter().position(|name| *name == month)? as i64;
    let year = number(year)? - i64::from(month >= 10);
    let years = 365 * year + year / 4 - year / 100 + year / 400;
    let days = years + (153 * month + 2) / 5 + number(day)? - 719_469;
    let minutes = (days * 24 + number(hours)?) * 60 + number(minutes)?;
    Some((minutes * 60 + number(seconds)?) * 1000)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_site_says_when_to_come_back() {
        for (text, seconds) in [
            ("Thu, 01 Jan 1970 00:00:00 GMT", 0),
            ("Thu, 29 Feb 2024 23:59:59 GMT", 1_709_251_199),
            ("Wed, 21 Oct 2026 07:28:00 GMT", 1_792_567_680),
            ("Fri, 01 Mar 2030 00:00:01 GMT", 1_898_553_601),
        ] {
            assert_eq!(date(text), Some(seconds * 1000), "{text}");
        }
        let now = 1_792_567_680_000;
        let wait =
            |text: &str| wait(&HeaderMap::from_iter([(RETRY_AFTER, text.parse().unwrap())]), now);
        assert_eq!(wait(" 120 "), Some(120_000));
        assert_eq!(wait("Wed, 21 Oct 2026 08:28:00 GMT"), Some(HOUR));
        for nothing in ["", "0", "-5", "soon", "Wed, 21 Oct 2026 07:28:00 GMT", "Wed, 21 Oct 2026"]
        {
            assert_eq!(wait(nothing), None, "{nothing}");
        }
    }

    #[test]
    fn each_pause_is_longer() {
        let pauses = |wait| {
            let limit = Limit { problem: "busy", wait };
            [0, 1, 2, 3, 4, 100].map(|before| limit.pause(before) / MINUTE)
        };
        assert_eq!(pauses(None), [60, 240, 720, 1440, 1440, 1440]);
        assert_eq!(pauses(Some(1)), [1, 60, 240, 720, 1440, 1440]);
        assert_eq!(pauses(Some(6 * HOUR)), [360, 360, 360, 720, 1440, 1440]);
        assert_eq!(pauses(Some(90 * LONGEST)), [1440; 6]);
    }
}
