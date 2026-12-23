//! What the database knows about the files of the books, and how a scan
//! changes it. The row of a book is updated, never replaced: what people
//! listened to goes with it.

use std::{collections::HashSet, path::PathBuf};

use rusqlite::{Connection, OptionalExtension, Row, Transaction, params};

use super::{
    book::{Content, Track},
    cover::Cover,
    identity,
    walk::Book,
};
use crate::{Error, Result, app::now_ms, catalog::mime, metadata};

const PAGE: i64 = 200;
/// Of a file: disc, track, and whether its tags describe the book.
const NUMBERS: usize = 5;
/// Of what the scan makes of the names and the tags of the files. With another
/// number, every book is read again once: only the file that describes it is opened.
/// It is below 128, and 0 is before the first change.
const RULES: u8 = 1;

/// The books of a folder that are not missing yet, in the order of their paths.
pub const PRESENT: &str = "select id, path from item
     where folder_id = ?1 and path > ?2 and missing_at is null order by path limit ?3";

/// A missing book, then the same one somewhere else that nobody opened yet.
/// The files are compared after that.
const TWINS: &str = "select old.id, new.id from item old
     join item new on new.duration_ms = old.duration_ms and new.id <> old.id
     left join item_detail on item_id = new.id
     where old.missing_at is not null and new.missing_at is null and old.duration_ms > 0
         and (new.size = old.size or new.match_key = old.match_key and new.match_key <> '')
         and coalesce(edited, '[]') = '[]'
         and not exists (select 1 from progress where item_id = new.id)
         and not exists (select 1 from listening where item_id = new.id)
         and not exists (select 1 from bookmark where item_id = new.id)
         and not exists (select 1 from list_item where item_id = new.id)";

/// A book of the database.
pub struct Known {
    pub id: i64,
    /// `None` if somebody asked to read all its files again.
    pub fingerprint: Option<Vec<u8>>,
    pub is_missing: bool,
}

impl Known {
    pub fn is(&self, fingerprint: &[u8; 32]) -> bool {
        self.fingerprint.as_deref().is_some_and(|known| known.starts_with(fingerprint))
    }

    /// Whether it was read with the rules of today.
    pub fn is_current(&self) -> bool {
        self.fingerprint.as_deref().and_then(|known| known.get(32)).map(|byte| byte >> 1)
            == Some(RULES)
    }

    fn read(row: &Row) -> rusqlite::Result<Self> {
        Ok(Self { id: row.get(0)?, fingerprint: row.get(1)?, is_missing: row.get(2)? })
    }
}

/// Where a book is.
pub struct Place {
    pub library: i64,
    pub folder: i64,
    pub path: String,
}

pub fn page(c: &Connection, folder: i64, after: &str) -> Result<Vec<(i64, String)>> {
    let mut statement = c.prepare_cached(PRESENT)?;
    let read = |row: &Row| Ok((row.get(0)?, row.get(1)?));
    let rows = statement.query_map(params![folder, after, PAGE], read)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The book that has this path.
pub fn at(c: &Connection, folder: i64, path: &str) -> Result<Option<Known>> {
    let sql = "select id, fingerprint, missing_at is not null
         from item where folder_id = ?1 and path = ?2";
    Ok(c.prepare_cached(sql)?.query_row(params![folder, path], Known::read).optional()?)
}

/// A book of one file is named after its folder, or after the file if another
/// book is beside it. Adding or removing that other one changes the name.
pub fn at_other_name(c: &Connection, folder: i64, book: &Book) -> Result<Option<Known>> {
    let [only] = &book.sounds[..] else { return Ok(None) };
    if only.path != book.path {
        return at(c, folder, &only.path);
    }
    let Some((parent, _)) = book.path.rsplit_once('/') else { return Ok(None) };
    let Some(known) = at(c, folder, parent)? else { return Ok(None) };
    let is_there = tracks(c, &known)?.iter().any(|track| track.path == only.path);
    Ok(is_there.then_some(known))
}

/// A book with its files, and the folder of its library if it still has one.
pub type Candidate = (Known, Vec<Track>, Option<(PathBuf, identity::Known)>);

pub fn candidate(c: &Connection, id: i64) -> Result<Option<Candidate>> {
    let sql = "select item.id, fingerprint, missing_at is not null, library_folder.id, library_folder.path
         from item left join library_folder on library_folder.id = folder_id where item.id = ?1";
    let read = |row: &Row| Ok((Known::read(row)?, row.get(3)?, row.get(4)?));
    let found = c.prepare_cached(sql)?.query_row([id], read).optional()?;
    let Some((known, folder, path)) = found else { return Ok(None) };
    let tracks = tracks(c, &known)?;
    let folder = match (folder, path) {
        (Some(id), Some::<String>(path)) => Some((path.into(), identity::known(c, id)?)),
        _ => None,
    };
    Ok(Some((known, tracks, folder)))
}

/// The files of a book as they were read, with the chapters inside them if the
/// database has those.
pub fn tracks(c: &Connection, item: &Known) -> Result<Vec<Track>> {
    let mut chapters: Vec<(i64, String)> = c
        .prepare_cached("select start_ms, title from chapter where item_id = ?1 order by start_ms")?
        .query_map([item.id], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let after = item.fingerprint.as_deref().unwrap_or_default().get(32..).unwrap_or_default();
    let (&first, numbers) = after.split_first().unwrap_or((&1, &[]));
    let has_outer_chapters = first & 1 == 1;
    let mut numbers = numbers.as_chunks::<NUMBERS>().0.iter();
    let mut tracks = Vec::new();
    let mut statement = c.prepare_cached(
        "select id, path, size, modified_at, start_ms, duration_ms, codec, channels, sample_rate,
             title
         from file where item_id = ?1 order by position",
    )?;
    let mut rows = statement.query([item.id])?;
    while let Some(row) = rows.next()? {
        let (start, duration_ms): (i64, i64) = (row.get(4)?, row.get(5)?);
        let inside = chapters.iter().take_while(|(at, _)| *at < start + duration_ms).count();
        let mut inside: Vec<_> = chapters.drain(..inside).collect();
        inside.iter_mut().for_each(|(at, _)| *at = (*at - start).max(0));
        if inside.len() < 2 {
            // It only stands for the file, and is made again from its title.
            inside.clear();
        }
        let [a, b, c, d, describes] = *numbers.next().unwrap_or(&[u8::MAX; NUMBERS]);
        let number = |bytes| Some(u16::from_le_bytes(bytes)).filter(|number| *number != u16::MAX);
        tracks.push(Track {
            id: Some(row.get(0)?),
            path: row.get(1)?,
            size: row.get(2)?,
            modified_at: row.get(3)?,
            duration_ms,
            codec: row.get(6)?,
            channels: row.get(7)?,
            sample_rate: row.get(8)?,
            title: row.get(9)?,
            disc: number([a, b]),
            track: number([c, d]),
            describes: describes == 1,
            chapters: (!has_outer_chapters).then_some(inside),
        });
    }
    Ok(tracks)
}

/// The fingerprint in the database is longer: it holds what only the next scan
/// needs to know, so that adding a file does not open the others.
fn with_numbers(fingerprint: &[u8; 32], content: &Content) -> Vec<u8> {
    let mut all = fingerprint.to_vec();
    all.push(RULES << 1 | u8::from(content.has_outer_chapters));
    for track in &content.tracks {
        for number in [track.disc, track.track] {
            all.extend(number.unwrap_or(u16::MAX).to_le_bytes());
        }
        all.push(track.describes.into());
    }
    all
}

/// Writes what was read, in a new row if `known` is none. Returns its number.
pub fn write(
    t: &Transaction,
    place: &Place,
    known: Option<i64>,
    fingerprint: &[u8; 32],
    content: &Content,
    cover: Option<Cover>,
) -> Result<i64> {
    // Taken off its library since the scan started.
    if !t.prepare_cached("select 1 from library_folder where id = ?1")?.exists([place.folder])? {
        return Err(Error::NotFound);
    }
    let now = now_ms();
    let library = |id| {
        let sql = "select library_id, fingerprint is null from item where id = ?1";
        let read = |row: &Row| Ok((row.get::<_, i64>(0)?, row.get(1)?));
        t.prepare_cached(sql)?.query_row([id], read).optional()
    };
    let (before, is_asked) = known.map(library).transpose()?.flatten().unzip();
    let id = match (known, before) {
        (Some(id), Some(_)) => id,
        _ => t
            .prepare_cached(
                "insert into item (library_id, title, sort_title, added_at)
                 values (?1, '', '', ?2) returning id",
            )?
            .query_row([place.library, now], |row| row.get(0))?,
    };
    // Another book was there. It waits for its files to be found elsewhere.
    t.prepare_cached(
        "update item set folder_id = null, missing_at = coalesce(missing_at, ?4)
         where folder_id = ?1 and path = ?2 and id <> ?3",
    )?
    .execute(params![place.folder, place.path, id, now])?;
    let mut fingerprint = with_numbers(fingerprint, content);
    if content.retry {
        // Nothing equals only zeros: the book is read again next time.
        fingerprint[..32].fill(0);
    }
    // Somebody asked to read all its files, maybe during this scan, and that is
    // not done yet.
    let is_still_asked = is_asked == Some(true) && (content.retry || !content.complete);
    let fingerprint = (!is_still_asked).then_some(fingerprint);
    t.prepare_cached(
        "update item set library_id = ?2, folder_id = ?3, path = ?4, fingerprint = ?5,
             missing_at = null, duration_ms = ?6, size = ?7, updated_at = ?8
         where id = ?1",
    )?
    .execute(params![
        id,
        place.library,
        place.folder,
        place.path,
        fingerprint,
        content.duration_ms(),
        content.tracks.iter().map(|track| track.size).sum::<i64>(),
        now
    ])?;
    match &content.metadata {
        Some(metadata) => metadata::write_found(t, id, metadata)?,
        // Its people and its series belong to the library.
        None if before.is_some_and(|before| before != place.library) => {
            metadata::write(t, id, &metadata::read(t, id)?)?;
        }
        None => {}
    }
    write_files(t, id, &content.tracks)?;

    // Read here: a person may have changed them during the scan.
    let edited = metadata::edited(t, id)?;
    if let Some(cover) = cover.filter(|_| !edited.contains("cover")) {
        t.prepare_cached("update item set cover = ?2, color = ?3 where id = ?1")?
            .execute(params![id, cover.number, cover.color])?;
    }
    if let Some(chapters) = content.chapters.as_ref().filter(|_| !edited.contains("chapters")) {
        t.prepare_cached("delete from chapter where item_id = ?1")?.execute([id])?;
        let mut insert = t.prepare_cached("insert into chapter values (?1, ?2, ?3)")?;
        for (start, title) in chapters {
            insert.execute(params![id, start, title])?;
        }
    }
    Ok(id)
}

/// A file keeps its number as long as it is there: a player may be reading it.
fn write_files(t: &Transaction, item: i64, tracks: &[Track]) -> Result<()> {
    let kept: HashSet<_> = tracks.iter().filter_map(|track| track.id).collect();
    let before: Vec<i64> = t
        .prepare_cached("select id from file where item_id = ?1")?
        .query_map([item], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for gone in before.iter().filter(|id| !kept.contains(id)) {
        t.prepare_cached("delete from file where id = ?1")?.execute([gone])?;
    }
    let mut start = 0;
    for (position, track) in tracks.iter().enumerate() {
        let seconds = track.duration_ms.max(1) as f64 / 1000.0;
        t.prepare_cached(
            "insert or replace into file (id, item_id, position, path, size, modified_at,
                 start_ms, duration_ms, mime, codec, bitrate, channels, sample_rate, title)
             values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
        )?
        .execute(params![
            track.id.filter(|id| before.contains(id)),
            item,
            position as i64,
            track.path,
            track.size,
            track.modified_at,
            start,
            track.duration_ms,
            mime(&track.path).unwrap_or_default(),
            track.codec,
            (track.size as f64 * 8.0 / seconds) as i64,
            track.channels,
            track.sample_rate,
            track.title
        ])?;
        start += track.duration_ms;
    }
    Ok(())
}

pub fn set_missing(t: &Transaction, items: &[i64]) -> Result<()> {
    let sql = "update item set missing_at = ?2 where id = ?1 and missing_at is null";
    for item in items {
        t.prepare_cached(sql)?.execute([*item, now_ms()])?;
    }
    Ok(())
}

/// Books that are missing, each with a copy that can take its place.
pub fn twins(c: &Connection) -> Result<Vec<(i64, i64)>> {
    let mut statement = c.prepare(TWINS)?;
    let mut rows = statement.query([])?;
    let (mut found, mut used) = (Vec::new(), HashSet::new());
    while let Some(row) = rows.next()? {
        let (old, new) = (row.get(0)?, row.get(1)?);
        let is_free = !used.contains(&old) && !used.contains(&new);
        if is_free && durations(c, old)? == durations(c, new)? {
            used.extend([old, new]);
            found.push((old, new));
        }
    }
    Ok(found)
}

fn durations(c: &Connection, item: i64) -> Result<Vec<i64>> {
    let sql = "select duration_ms from file where item_id = ?1 order by duration_ms";
    let mut statement = c.prepare_cached(sql)?;
    let rows = statement.query_map([item], |row| row.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Somebody copied a book, then removed the first copy: a scan in between saw
/// two books. The one that people listened to takes the files of the other.
pub fn reunite(t: &Transaction, old: i64, new: i64) -> Result<()> {
    // Somebody may have opened it a moment ago. Only this pair is looked at: a
    // whole library may be on a new disk.
    let sql = format!("{TWINS} and old.id = ?1 and new.id = ?2");
    if !t.prepare_cached(&sql)?.exists([old, new])? {
        return Ok(());
    }
    let edited = metadata::edited(t, old)?;
    let found = metadata::read(t, new)?;
    t.execute("delete from file where item_id = ?1", [old])?;
    t.execute("update file set item_id = ?1 where item_id = ?2", [old, new])?;
    if !edited.contains("chapters") {
        t.execute("delete from chapter where item_id = ?1", [old])?;
        t.execute("update chapter set item_id = ?1 where item_id = ?2", [old, new])?;
    }
    if !edited.contains("cover") {
        let sql = "update item set (cover, color) = (select cover, color from item where id = ?2)
             where id = ?1";
        t.execute(sql, [old, new])?;
    }
    // Two books cannot have the same path, even for a moment.
    let sql = "delete from item where id = ?1
         returning library_id, folder_id, path, fingerprint, size";
    let (library, folder, path, fingerprint, size) = t.query_row(sql, [new], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, Option<i64>>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, Option<Vec<u8>>>(3)?,
            row.get::<_, i64>(4)?,
        ))
    })?;
    t.execute(
        "update item set library_id = ?2, folder_id = ?3, path = ?4, fingerprint = ?5, size = ?6,
             missing_at = null
         where id = ?1",
        params![old, library, folder, path, fingerprint, size],
    )?;
    metadata::write_found(t, old, &found)
}
