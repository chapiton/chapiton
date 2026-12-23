//! The torrents that were fetched and that no program has yet.
//!
//! A tracker counts each fetch, and punishes the person whose account makes too
//! many: one of them serves for all the attempts. These are files and not rows,
//! because a backup is a copy of the database, and each may hold what opens the
//! account of a person on a tracker.

use std::{collections::HashSet, io, path::PathBuf};

use rusqlite::{Connection, Rows, params};
use sha2::{Digest, Sha256};
use tokio::fs;

use super::{State, flow};
use crate::{
    Result,
    app::{App, now_ms},
    services::{Torrent, torrent},
};

/// Of the name of a file.
const LENGTH: usize = 40;
/// While it is written.
const PART: &str = ".part";

/// Names a release of one tracker. The same torrent has another name if it comes
/// from another one: the rule of that one says nothing about this file.
pub fn name(release: &str, indexer: &str, indexer_id: i64, private: bool) -> Result<String> {
    let all = serde_json::to_vec(&(release, indexer, indexer_id, private))?;
    Ok(torrent::hex(&Sha256::digest(all))[..LENGTH].to_owned())
}

fn folder(app: &App) -> PathBuf {
    app.data_dir.join("torrents")
}

/// `None` if it was never fetched, or if the disk has something else there: a part
/// of it, or a torrent that does not have this info hash.
pub async fn read(
    app: &App,
    name: &str,
    private: bool,
    info_hash: Option<&str>,
) -> Result<Option<Torrent>> {
    let _turn = app.requests.0.torrents.lock().await;
    match fs::read(folder(app).join(name)).await {
        Ok(content) => {
            let torrent = Torrent::from_content(content, private);
            Ok(torrent.filter(|torrent| info_hash.is_none_or(|hash| torrent.has_hash(hash))))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// All of it is on the disk before it gets its name.
pub async fn keep(app: &App, name: &str, torrent: &Torrent) -> Result<()> {
    let _turn = app.requests.0.torrents.lock().await;
    let folder = folder(app);
    fs::DirBuilder::new().recursive(true).mode(0o700).create(&folder).await?;
    let part = folder.join(format!("{name}{PART}"));
    torrent::write(&part, torrent.content()).await?;
    fs::File::open(&part).await?.sync_all().await?;
    Ok(fs::rename(&part, folder.join(name)).await?)
}

/// Removes those of the releases that a program has, or that nobody tries any
/// more, and what a stop left half-written.
pub async fn clean(app: &App) -> Result<()> {
    let _turn = app.requests.0.torrents.lock().await;
    let mut files = match fs::read_dir(folder(app)).await {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        files => files?,
    };
    let mut there = Vec::new();
    while let Some(file) = files.next_entry().await? {
        let is_ours = |name: &str| {
            let name = name.strip_suffix(PART).unwrap_or(name);
            name.len() == LENGTH && name.bytes().all(|letter| letter.is_ascii_hexdigit())
        };
        there.extend(file.file_name().into_string().ok().filter(|name| is_ours(name)));
    }
    if there.is_empty() {
        return Ok(());
    }
    let wanted = app.db.read(wanted).await?;
    for name in there.iter().filter(|name| !wanted.contains(*name)) {
        if let Err(error) = fs::remove_file(folder(app).join(name)).await {
            tracing::warn!(%error, name, "a torrent that nobody needs stays on the disk for now");
        }
    }
    Ok(())
}

/// Also those of a request that waits for a person: it may go on from there.
fn wanted(connection: &Connection) -> Result<HashSet<String>> {
    let mut statement = connection.prepare_cached(
        "select found.release_key, indexer, indexer_id, private
         from request join found_release as found on found.request_id = request.id
         where request.state in (?1, ?2)
             and not exists (select 1 from refused_release as refused
                 where refused.asin = request.asin and refused.release_key = found.release_key
                     and (refused.reason <> 'failed' or refused.created_at > ?3))",
    )?;
    let since = now_ms() - flow::FAILED_FOR_MS;
    names(statement.query(params![State::Searching, State::Stopped, since])?)
}

/// Those that the releases of one request may have.
pub fn of(connection: &Connection, request: i64) -> Result<HashSet<String>> {
    let mut statement = connection.prepare_cached(
        "select release_key, indexer, indexer_id, private from found_release
         where request_id = ?1",
    )?;
    names(statement.query([request])?)
}

fn names(mut rows: Rows) -> Result<HashSet<String>> {
    let mut names = HashSet::new();
    while let Some(row) = rows.next()? {
        let text = |column| row.get_ref(column)?.as_str().map_err(rusqlite::Error::from);
        names.insert(name(text(0)?, text(1)?, row.get(2)?, row.get(3)?)?);
    }
    Ok(names)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One may be allowed to go to TorBox, and the other not.
    #[test]
    fn the_same_release_of_another_tracker_is_another_file() {
        let name = |indexer, id, private| name(&"a".repeat(40), indexer, id, private).ok();
        let names = [
            name("Harbour", 1, true),
            name("Harbour", 1, false),
            name("Harbour", 2, true),
            name("Quiet Pier", 1, true),
        ];
        assert_eq!(names.iter().collect::<HashSet<_>>().len(), names.len());
        assert_eq!(names[0], name("Harbour", 1, true));
    }
}
