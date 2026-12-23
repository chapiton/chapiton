//! The torrents that were fetched and that no program has yet.
//!
//! A tracker counts each fetch, and punishes the person whose account makes too
//! many: one of them serves for all the attempts. These are files and not rows,
//! because a backup is a copy of the database, and each may hold what opens the
//! account of a person on a tracker.

use std::{collections::HashSet, io, path::PathBuf};

use rusqlite::{Connection, params};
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

/// Names a release of one tracker. The same torrent has another name if it comes
/// from another one: the rule of that one says nothing about this file.
pub fn name(release: &str, indexer: &str, indexer_id: i64, private: bool) -> Result<String> {
    let all = serde_json::to_vec(&(release, indexer, indexer_id, private))?;
    Ok(torrent::hex(&Sha256::digest(all))[..LENGTH].to_owned())
}

fn folder(app: &App) -> PathBuf {
    app.data_dir.join("torrents")
}

/// `None` if it was never fetched, or if the disk only has a part of it.
pub async fn read(app: &App, name: &str, private: bool) -> Result<Option<Torrent>> {
    let _turn = app.requests.0.torrents.lock().await;
    match fs::read(folder(app).join(name)).await {
        Ok(content) => Ok(Torrent::from_content(content, private)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

pub async fn keep(app: &App, name: &str, torrent: &Torrent) -> Result<()> {
    let _turn = app.requests.0.torrents.lock().await;
    let folder = folder(app);
    fs::DirBuilder::new().recursive(true).mode(0o700).create(&folder).await?;
    torrent::write(&folder.join(name), torrent.content()).await
}

/// Removes those of the releases that a program has, or that nobody tries any
/// more.
pub async fn clean(app: &App) -> Result<()> {
    let _turn = app.requests.0.torrents.lock().await;
    let mut files = match fs::read_dir(folder(app)).await {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        files => files?,
    };
    let mut there = Vec::new();
    while let Some(file) = files.next_entry().await? {
        let is_ours = |name: &str| {
            name.len() == LENGTH && name.bytes().all(|letter| letter.is_ascii_hexdigit())
        };
        there.extend(file.file_name().into_string().ok().filter(|name| is_ours(name)));
    }
    if there.is_empty() {
        return Ok(());
    }
    let wanted = app.db.read(wanted).await?;
    for name in there.iter().filter(|name| !wanted.contains(*name)) {
        fs::remove_file(folder(app).join(name)).await?;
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
    let mut rows = statement.query(params![State::Searching, State::Stopped, since])?;
    let mut wanted = HashSet::new();
    while let Some(row) = rows.next()? {
        let text = |column| row.get_ref(column)?.as_str().map_err(rusqlite::Error::from);
        wanted.insert(name(text(0)?, text(1)?, row.get(2)?, row.get(3)?)?);
    }
    Ok(wanted)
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
